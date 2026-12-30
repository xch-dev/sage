//! Reads the files that `clvm://<coin id>/<name>` URIs stand for, which a program on the
//! blockchain makes. They need no web server, and are there for as long as the chain is.
//!
//! The coin is an index. Its puzzle has the remark `(1 "clvm-uri" "index" PROGRAM FILE ...)`,
//! where the program and each file are a list of coin ids. The puzzle of each of those has the
//! remark `(1 "clvm-uri" "page" BYTES)`, and the bytes of the pages one after another are the
//! file. The program is serialized CLVM. It's run with the solution `(name file ...)`, and the
//! atom it returns is what the URI stands for.
//!
//! The puzzles of these coins are nothing but their quoted conditions, so they're read without
//! running them. A coin id commits to the puzzle, so a peer can't answer with another one. The
//! result is still checked against the hash in the NFT, as for any other URI.
//!
//! NFTs can be sent to anyone, and their URIs are fetched automatically, so everything here is
//! limited. Only one collection is loaded at a time, slowly enough that it doesn't get in the way
//! of syncing with the same peers, and what couldn't be loaded isn't requested again for a while.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, LazyLock},
    time::Duration,
};

use chia_wallet_sdk::{
    clvmr::{
        ChiaDialect, ClvmFlags,
        cost::Cost,
        dialect::{Dialect, OperatorSet},
        error::EvalErr,
        reduction::Response,
        run_program,
        serde::{node_from_bytes, node_to_bytes},
    },
    prelude::*,
};
use futures_util::{StreamExt, TryStreamExt, stream};
use sage_assets::Download;
use thiserror::Error;
use tokio::{
    sync::Mutex,
    task::spawn_blocking,
    time::{Instant, sleep, sleep_until, timeout},
};
use tracing::debug;

use crate::{PeerState, WalletError, WalletPeer};

const SCHEME: &str = "clvm://";
const QUOTE: [u8; 1] = [1];
const REMARK: [u8; 1] = [1];
const TAG: &[u8] = b"clvm-uri";

/// The most pages that the program and its files may have together.
const MAX_PAGES: usize = 100;

/// The most files that there may be besides the program.
const MAX_FILES: usize = 16;

/// The most bytes that the program and its files may have together.
const MAX_SIZE: usize = 16 * 1024 * 1024;

/// The most bytes that a puzzle may have. A larger one doesn't fit in a block.
const MAX_PUZZLE_SIZE: usize = 1024 * 1024;

/// The most that running a program may cost. A block may cost a hundred times as much. It can't
/// make more than about 10 MB with this.
const MAX_COST: u64 = 100_000_000;

/// The most bytes that a number may have to be multiplied or divided, since the time that takes
/// grows faster than its cost.
const MAX_FACTOR_SIZE: usize = 1024;

/// The most memory that running a program may use, which is the same as in the mempool.
const MAX_HEAP: usize = 500_000_000;

/// The most bytes of programs and files that are kept, since every NFT of a collection has the
/// same ones.
const MAX_CACHED_SIZE: usize = 4 * MAX_SIZE;

/// The most programs that are kept, and the most failures that are remembered.
const MAX_CACHED: usize = 256;

/// The most URIs of an NFT that are looked at. Anyone who had the NFT may have added some.
const MAX_URIS: usize = 10;

/// How long to wait before requesting something again that wasn't there.
const MISSING_DELAY: Duration = Duration::from_mins(10);

/// How long to wait before requesting something again that peers couldn't answer. This is short,
/// since every NFT of the collection goes without its files until then.
const NO_ANSWER_DELAY: Duration = Duration::from_secs(30);

/// The time between requests. Peers allow about 1000 a minute, which syncing needs as well.
const REQUEST_INTERVAL: Duration = Duration::from_millis(150);

/// How many pages are requested from a peer at the same time.
const CONCURRENT_PAGES: usize = 4;

/// How many peers are asked before giving up until later.
const MAX_PEERS: usize = 3;

/// The time limit for getting a program and its files from one peer.
const LOAD_TIMEOUT: Duration = Duration::from_mins(1);

/// How long to wait for the first peer to connect.
const PEER_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClvmUri {
    pub index: Bytes32,
    pub name: String,
}

impl ClvmUri {
    /// Returns `None` if it's any other kind of URI, or isn't written the one way it can be.
    pub fn parse(uri: &str) -> Option<Self> {
        let (index, name) = uri.strip_prefix(SCHEME)?.split_once('/')?;

        // Other characters could be changed by whatever handles URIs, so they aren't allowed.
        let is_name = name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'));

        if index.bytes().any(|b| b.is_ascii_uppercase()) || !is_name {
            return None;
        }

        Some(Self {
            index: hex::decode(index).ok()?.try_into().ok()?,
            name: name.to_string(),
        })
    }
}

/// What came of looking for a file with a certain hash.
#[derive(Debug)]
pub enum ClvmFetch {
    Found(Download),
    /// None of the URIs lead to the file.
    NotFound,
    /// Peers couldn't answer, so it may be there.
    TryLater,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
enum ClvmUriError {
    /// It isn't what it should be, which can't change.
    #[error("{0}")]
    Invalid(&'static str),

    #[error("a coin doesn't exist or isn't spent")]
    Missing,

    #[error("peers couldn't answer")]
    NoAnswer,
}

impl ClvmUriError {
    /// How long this is remembered, unless it's for good.
    fn retry_delay(self) -> Option<Duration> {
        match self {
            Self::Invalid(..) => None,
            Self::Missing => Some(MISSING_DELAY),
            Self::NoAnswer => Some(NO_ANSWER_DELAY),
        }
    }
}

impl From<WalletError> for ClvmUriError {
    fn from(error: WalletError) -> Self {
        match error {
            WalletError::MissingCoin(..) | WalletError::MissingSpend(..) => Self::Missing,
            _ => Self::NoAnswer,
        }
    }
}

/// A program and its files, which make the files of a collection.
#[derive(Debug, PartialEq, Eq)]
struct ClvmView {
    program: Vec<u8>,
    files: Vec<Vec<u8>>,
}

impl ClvmView {
    fn size(&self) -> usize {
        self.program.len() + self.files.iter().map(Vec::len).sum::<usize>()
    }

    fn draw(&self, name: &str) -> Result<Vec<u8>, ClvmUriError> {
        const TOO_LARGE: ClvmUriError = ClvmUriError::Invalid("the program needs too much memory");

        let mut allocator = Allocator::new_limited(MAX_HEAP);

        let program = node_from_bytes(&mut allocator, &self.program)
            .map_err(|_| ClvmUriError::Invalid("the program can't be read"))?;

        // There's only one way to write a program, so that nobody reads it differently.
        if !node_to_bytes(&allocator, program).is_ok_and(|bytes| bytes == self.program) {
            return Err(ClvmUriError::Invalid(
                "the program isn't in its shortest form",
            ));
        }

        let mut solution = NodePtr::NIL;
        for file in self.files.iter().rev() {
            let file = allocator.new_atom(file).map_err(|_| TOO_LARGE)?;
            solution = allocator.new_pair(file, solution).map_err(|_| TOO_LARGE)?;
        }
        let name = allocator.new_atom(name.as_bytes()).map_err(|_| TOO_LARGE)?;
        let solution = allocator.new_pair(name, solution).map_err(|_| TOO_LARGE)?;

        let dialect = ClvmUriDialect::new();
        let output = run_program(&mut allocator, &dialect, program, solution, MAX_COST)
            .map_err(|_| ClvmUriError::Invalid("the program failed"))?
            .1;

        if !matches!(allocator.sexp(output), SExp::Atom) {
            return Err(ClvmUriError::Invalid("the program returned a list"));
        }

        Ok(allocator.atom(output).as_ref().to_vec())
    }
}

/// What a program may use. Its operators and what they cost stay the same when Chia gets new ones
/// or changes the costs, so that a file which was there once is always there.
struct ClvmUriDialect(ChiaDialect);

impl ClvmUriDialect {
    fn new() -> Self {
        Self(ChiaDialect::new(ClvmFlags::NO_UNKNOWN_OPS))
    }
}

impl Dialect for ClvmUriDialect {
    fn quote_kw(&self) -> u32 {
        self.0.quote_kw()
    }

    fn apply_kw(&self) -> u32 {
        self.0.apply_kw()
    }

    fn softfork_kw(&self) -> u32 {
        // No operator is this large, so there's none for soft forks.
        u32::MAX
    }

    fn softfork_extension(&self, _ext: u32) -> OperatorSet {
        OperatorSet::Default
    }

    fn flags(&self) -> ClvmFlags {
        self.0.flags()
    }

    fn gc_candidate(&self, allocator: &Allocator, op: NodePtr) -> bool {
        self.0.gc_candidate(allocator, op)
    }

    fn allow_unknown_ops(&self) -> bool {
        false
    }

    fn op(
        &self,
        allocator: &mut Allocator,
        op: NodePtr,
        args: NodePtr,
        max_cost: Cost,
        extensions: OperatorSet,
    ) -> Response {
        match allocator.small_number(op) {
            // `* / divmod %`
            Some(18..=20 | 61) => {
                let mut rest = args;
                while let Some((arg, next)) = allocator.next(rest) {
                    if matches!(allocator.sexp(arg), SExp::Atom)
                        && allocator.atom_len(arg) > MAX_FACTOR_SIZE
                    {
                        return Err(EvalErr::InvalidOpArg(arg, "too long".to_string()));
                    }
                    rest = next;
                }
            }
            // `i c f r l = >s sha256 substr strlen concat + - > ash lsh logand logior logxor
            // lognot not any all`
            Some(3..=7 | 9..=14 | 16 | 17 | 21..=27 | 32..=34) => {}
            _ => return Err(EvalErr::Unimplemented(op)),
        }

        self.0.op(allocator, op, args, max_cost, extensions)
    }
}

type Key = (Bytes32, Bytes32);

/// Everything that was loaded lately, or couldn't be. The keys are the genesis challenge and the
/// index, since a coin that's missing may be there on another network.
#[derive(Debug, Default)]
struct Cache {
    /// The one that was used last is at the end.
    views: VecDeque<(Key, Arc<ClvmView>)>,
    failures: VecDeque<(Key, ClvmUriError, Instant)>,
}

impl Cache {
    fn get(&mut self, key: Key) -> Option<Result<Arc<ClvmView>, ClvmUriError>> {
        if let Some(position) = self.views.iter().position(|(id, _)| *id == key) {
            let (_, view) = self.views.remove(position)?;
            self.views.push_back((key, view.clone()));
            return Some(Ok(view));
        }

        self.failures
            .iter()
            .find(|(id, error, time)| {
                *id == key
                    && error
                        .retry_delay()
                        .is_none_or(|delay| time.elapsed() < delay)
            })
            .map(|(_, error, _)| Err(*error))
    }

    fn insert(&mut self, key: Key, result: Result<Arc<ClvmView>, ClvmUriError>) {
        self.failures.retain(|(id, ..)| *id != key);

        match result {
            Ok(view) => self.views.push_back((key, view)),
            Err(error) => self.failures.push_back((key, error, Instant::now())),
        }

        while self.views.len() > MAX_CACHED
            || self
                .views
                .iter()
                .map(|(_, view)| view.size())
                .sum::<usize>()
                > MAX_CACHED_SIZE
        {
            self.views.pop_front();
        }

        if self.failures.len() > MAX_CACHED {
            self.failures.pop_front();
        }
    }
}

/// Spreads out requests to peers.
#[derive(Debug, Default)]
struct Pace {
    next_request: Option<Instant>,
}

impl Pace {
    /// The time that the next request may be made.
    fn next(&mut self) -> Instant {
        let now = Instant::now();
        let time = self.next_request.map_or(now, |time| time.max(now));
        self.next_request = Some(time + REQUEST_INTERVAL);
        time
    }
}

#[derive(Debug, Default)]
struct ClvmReader {
    cache: Arc<Mutex<Cache>>,
    /// Held while loading, so that there's only one at a time.
    loading: Arc<Mutex<Pace>>,
    /// Held while running a program, to limit the memory and processors that they can use.
    drawing: Arc<Mutex<()>>,
}

static READER: LazyLock<ClvmReader> = LazyLock::new(ClvmReader::default);

/// Gets the first file that matches the hash from the URIs that are `clvm://` ones.
pub async fn fetch_clvm_uris(
    state: &Arc<Mutex<PeerState>>,
    genesis_challenge: Bytes32,
    uris: &[String],
    hash: Bytes32,
) -> ClvmFetch {
    READER.fetch(state, genesis_challenge, uris, hash).await
}

impl ClvmReader {
    async fn fetch(
        &self,
        state: &Arc<Mutex<PeerState>>,
        genesis_challenge: Bytes32,
        uris: &[String],
        hash: Bytes32,
    ) -> ClvmFetch {
        let mut result = ClvmFetch::NotFound;

        // The URIs that an NFT is created with come after those that were added later.
        for uri in uris.iter().rev().take(MAX_URIS) {
            let Some(parsed) = ClvmUri::parse(uri) else {
                continue;
            };

            match self.fetch_one(state, genesis_challenge, &parsed).await {
                Ok(blob) => {
                    let download = Download::from_named_blob(blob, &parsed.name);

                    if download.hash == hash {
                        return ClvmFetch::Found(download);
                    }

                    debug!("Hash mismatch for {uri}, found {}", download.hash);
                }
                Err(error) => {
                    debug!("Nothing to show for {uri}: {error}");

                    if error == ClvmUriError::NoAnswer {
                        result = ClvmFetch::TryLater;
                    }
                }
            }
        }

        result
    }

    async fn fetch_one(
        &self,
        state: &Arc<Mutex<PeerState>>,
        genesis_challenge: Bytes32,
        uri: &ClvmUri,
    ) -> Result<Vec<u8>, ClvmUriError> {
        let view = self.view(state, genesis_challenge, uri.index).await?;
        let name = uri.name.clone();
        let permit = self.drawing.clone().lock_owned().await;

        spawn_blocking(move || {
            // The program keeps running even if nothing waits for it anymore.
            let _permit = permit;
            view.draw(&name)
        })
        .await
        .unwrap_or(Err(ClvmUriError::NoAnswer))
    }

    async fn view(
        &self,
        state: &Arc<Mutex<PeerState>>,
        genesis_challenge: Bytes32,
        index: Bytes32,
    ) -> Result<Arc<ClvmView>, ClvmUriError> {
        let key = (genesis_challenge, index);

        if let Some(cached) = self.cache.lock().await.get(key) {
            return cached;
        }

        // This isn't remembered, so that it works as soon as a peer connects.
        let peers = connected_peers(state).await?;
        let mut pace = self.loading.clone().lock_owned().await;

        // It may have been loaded for another NFT in the meantime.
        if let Some(cached) = self.cache.lock().await.get(key) {
            return cached;
        }

        let cache = self.cache.clone();

        // This has its own task, so that it's still cached if the caller stops waiting.
        tokio::spawn(async move {
            let result = load_view(&mut pace, &peers, genesis_challenge, index)
                .await
                .map(Arc::new);
            cache.lock().await.insert(key, result.clone());
            result
        })
        .await
        .unwrap_or(Err(ClvmUriError::NoAnswer))
    }
}

async fn load_view(
    pace: &mut Pace,
    peers: &[WalletPeer],
    genesis_challenge: Bytes32,
    index: Bytes32,
) -> Result<ClvmView, ClvmUriError> {
    let mut last_error = ClvmUriError::Missing;

    for peer in peers {
        let load = load_view_from_peer(pace, peer, genesis_challenge, index);

        match timeout(LOAD_TIMEOUT, load).await {
            Ok(Ok(view)) => return Ok(view),
            // The coin ids prove what's there, so other peers can't have anything else.
            Ok(Err(error @ ClvmUriError::Invalid(..))) => return Err(error),
            Ok(Err(ClvmUriError::Missing)) => {}
            Ok(Err(ClvmUriError::NoAnswer)) | Err(..) => {
                debug!("Peer {} can't provide {index}", peer.socket_addr());
                last_error = ClvmUriError::NoAnswer;
            }
        }
    }

    Err(last_error)
}

/// The peers to ask, in order. Waits for a moment if there aren't any, for example because the
/// wallet was just opened.
async fn connected_peers(state: &Mutex<PeerState>) -> Result<Vec<WalletPeer>, ClvmUriError> {
    timeout(PEER_TIMEOUT, async {
        loop {
            let peers: Vec<WalletPeer> = state
                .lock()
                .await
                .peers_by_peak()
                .take(MAX_PEERS)
                .cloned()
                .collect();

            if !peers.is_empty() {
                return peers;
            }

            sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .map_err(|_| ClvmUriError::NoAnswer)
}

async fn load_view_from_peer(
    pace: &mut Pace,
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    index: Bytes32,
) -> Result<ClvmView, ClvmUriError> {
    sleep_until(pace.next()).await;
    let index = SpentCoin::new(peer.fetch_coin(index, genesis_challenge).await?, index)?;

    sleep_until(pace.next()).await;
    let files = read_puzzle(peer, index, parse_index).await?;
    let coin_ids: Vec<Bytes32> = files.iter().flatten().copied().collect();

    sleep_until(pace.next()).await;
    let coins: HashMap<Bytes32, CoinState> = peer
        .fetch_coins(coin_ids.clone(), genesis_challenge)
        .await?
        .into_iter()
        .map(|state| (state.coin.coin_id(), state))
        .collect();

    // Every page has to be there before any of them are requested. Each is only requested once,
    // even if it's used many times.
    let mut seen = HashSet::new();
    let coins = coin_ids
        .iter()
        .filter(|id| seen.insert(**id))
        .map(|id| SpentCoin::new(*coins.get(id).ok_or(ClvmUriError::Missing)?, *id))
        .collect::<Result<Vec<_>, _>>()?;

    let mut size = 0;
    let mut pages = HashMap::new();
    let mut requests = stream::iter(coins)
        .map(|spent| {
            let time = pace.next();
            async move {
                sleep_until(time).await;
                let page = read_puzzle(peer, spent, parse_page).await?;
                Ok::<_, ClvmUriError>((spent.coin.coin_id(), page))
            }
        })
        .buffered(CONCURRENT_PAGES);

    while let Some((id, page)) = requests.try_next().await? {
        size += page.len() * coin_ids.iter().filter(|other| **other == id).count();

        if size > MAX_SIZE {
            return Err(ClvmUriError::Invalid("the files are too large"));
        }

        pages.insert(id, page);
    }

    let mut files = files.into_iter().map(|file| {
        file.iter()
            .filter_map(|id| pages.get(id))
            .flatten()
            .copied()
            .collect()
    });

    Ok(ClvmView {
        program: files.next().unwrap_or_default(),
        files: files.collect(),
    })
}

#[derive(Debug, Clone, Copy)]
struct SpentCoin {
    coin: Coin,
    spent_height: u32,
}

impl SpentCoin {
    /// Everything else that's read is checked against the coin, so it has to be the right one.
    fn new(state: CoinState, coin_id: Bytes32) -> Result<Self, ClvmUriError> {
        if state.coin.coin_id() != coin_id {
            return Err(ClvmUriError::NoAnswer);
        }

        Ok(Self {
            coin: state.coin,
            spent_height: state.spent_height.ok_or(ClvmUriError::Missing)?,
        })
    }
}

/// Reads something from the puzzle that a coin was spent with, which is checked against the coin.
async fn read_puzzle<T: Send + 'static>(
    peer: &WalletPeer,
    spent: SpentCoin,
    parse: fn(&Allocator, NodePtr) -> Result<T, ClvmUriError>,
) -> Result<T, ClvmUriError> {
    let (puzzle, _) = peer
        .fetch_puzzle_solution(spent.coin.coin_id(), spent.spent_height)
        .await?;

    if puzzle.len() > MAX_PUZZLE_SIZE {
        return Err(ClvmUriError::NoAnswer);
    }

    spawn_blocking(move || {
        let mut allocator = Allocator::new_limited(MAX_HEAP);
        let ptr = puzzle
            .to_clvm(&mut allocator)
            .map_err(|_| ClvmUriError::NoAnswer)?;

        if Bytes32::from(tree_hash(&allocator, ptr)) != spent.coin.puzzle_hash {
            return Err(ClvmUriError::NoAnswer);
        }

        parse(&allocator, ptr)
    })
    .await
    .unwrap_or(Err(ClvmUriError::NoAnswer))
}

/// The coin ids of the pages of the program, and of each file.
fn parse_index(allocator: &Allocator, puzzle: NodePtr) -> Result<Vec<Vec<Bytes32>>, ClvmUriError> {
    let rest = find_remark(allocator, puzzle, b"index")?;

    let files = Vec::<Vec<Bytes32>>::from_clvm(allocator, rest)
        .map_err(|_| ClvmUriError::Invalid("the index doesn't name coins"))?;

    if files.is_empty() {
        return Err(ClvmUriError::Invalid("the index has no program"));
    }

    if files.len() > 1 + MAX_FILES {
        return Err(ClvmUriError::Invalid("there are too many files"));
    }

    if files.iter().map(Vec::len).sum::<usize>() > MAX_PAGES {
        return Err(ClvmUriError::Invalid("there are too many pages"));
    }

    Ok(files)
}

fn parse_page(allocator: &Allocator, puzzle: NodePtr) -> Result<Vec<u8>, ClvmUriError> {
    let rest = find_remark(allocator, puzzle, b"page")?;

    Vec::<NodePtr>::from_clvm(allocator, rest)
        .ok()
        .and_then(|rest| Bytes::from_clvm(allocator, *rest.first()?).ok())
        .map(|page| page.to_vec())
        .ok_or(ClvmUriError::Invalid("a page has no bytes"))
}

/// What comes after the kind, in the first remark of that kind.
fn find_remark(
    allocator: &Allocator,
    puzzle: NodePtr,
    kind: &[u8],
) -> Result<NodePtr, ClvmUriError> {
    const MISSING: ClvmUriError = ClvmUriError::Invalid("a coin doesn't have the remark");

    let Some((quote, conditions)) = allocator.next(puzzle) else {
        return Err(MISSING);
    };

    if !is_atom(allocator, quote, &QUOTE) {
        return Err(MISSING);
    }

    Vec::<NodePtr>::from_clvm(allocator, conditions)
        .map_err(|_| MISSING)?
        .into_iter()
        .filter(|condition| Vec::<NodePtr>::from_clvm(allocator, *condition).is_ok())
        .filter_map(|condition| {
            <(NodePtr, (NodePtr, (NodePtr, NodePtr)))>::from_clvm(allocator, condition).ok()
        })
        .find(|(opcode, (tag, (found, _)))| {
            is_atom(allocator, *opcode, &REMARK)
                && is_atom(allocator, *tag, TAG)
                && is_atom(allocator, *found, kind)
        })
        .map(|(_, (_, (_, rest)))| rest)
        .ok_or(MISSING)
}

fn is_atom(allocator: &Allocator, node: NodePtr, expected: &[u8]) -> bool {
    matches!(allocator.sexp(node), SExp::Atom) && allocator.atom(node).as_ref() == expected
}

#[cfg(test)]
pub(crate) mod tests {
    use chia_wallet_sdk::clvm_traits::{clvm_list, clvm_quote};
    use hex_literal::hex;

    use super::*;
    use crate::TestWallet;

    /// `(concat 2 (q . "|") 5 (q . "|") 11)`, which shows everything that a program is given.
    const JOIN: [u8; 17] = hex!("ff0eff02ffff017cff05ffff017cff0b80");

    /// `(a (q 2 2 (c 2 ())) (c (q 2 2 (c 2 ())) ()))`, which calls itself forever.
    const ENDLESS: [u8; 41] =
        hex!("ff02ffff01ff02ff02ffff04ff02ff808080ffff04ffff01ff02ff02ffff04ff02ff808080ff808080");

    fn puzzle(value: impl ToClvm<Allocator>) -> anyhow::Result<Program> {
        let mut allocator = Allocator::new();
        let ptr = clvm_quote!(value).to_clvm(&mut allocator)?;
        Ok(Program::from_clvm(&allocator, ptr)?)
    }

    pub fn page(bytes: &[u8]) -> anyhow::Result<Program> {
        puzzle([clvm_list!(1, "clvm-uri", "page", Bytes::from(bytes))])
    }

    pub fn index(files: &[&[Bytes32]]) -> anyhow::Result<Program> {
        let files: Vec<Vec<Bytes32>> = files.iter().map(|file| file.to_vec()).collect();
        puzzle([(1, ("clvm-uri", ("index", files)))])
    }

    pub fn uri(index: Bytes32, name: &str) -> String {
        format!("clvm://{index}/{name}")
    }

    fn sha256(blob: &[u8]) -> Bytes32 {
        Download::from_named_blob(blob.to_vec(), "").hash
    }

    /// Creates a coin that holds nothing, and spends it with the puzzle.
    pub async fn publish(test: &TestWallet, puzzle: Program) -> anyhow::Result<Bytes32> {
        let mut allocator = Allocator::new();
        let ptr = puzzle.to_clvm(&mut allocator)?;
        let puzzle_hash = tree_hash(&allocator, ptr).into();
        let mut sim = test.sim.lock().await;
        let coin = sim.new_coin(puzzle_hash, 0);
        let spend = CoinSpend::new(coin, puzzle, Program::from(vec![0x80]));
        sim.spend_coins(vec![spend], &[])?;
        Ok(coin.coin_id())
    }

    async fn fetch(
        reader: &ClvmReader,
        test: &TestWallet,
        uris: &[String],
        hash: Bytes32,
    ) -> ClvmFetch {
        let genesis_challenge = test.sim.config().genesis_challenge;
        reader
            .fetch(&test.state, genesis_challenge, uris, hash)
            .await
    }

    async fn error(reader: &ClvmReader, test: &TestWallet, index: Bytes32) -> ClvmUriError {
        let genesis_challenge = test.sim.config().genesis_challenge;
        let uri = ClvmUri::parse(&uri(index, "1.svg")).unwrap();
        reader
            .fetch_one(&test.state, genesis_challenge, &uri)
            .await
            .unwrap_err()
    }

    #[test]
    fn parses_only_the_one_way_to_write_a_uri() {
        let index = Bytes32::new([0xab; 32]);

        assert_eq!(
            ClvmUri::parse(&uri(index, "7-1234567-89.svg")),
            Some(ClvmUri {
                index,
                name: "7-1234567-89.svg".to_string()
            })
        );
        assert!(ClvmUri::parse(&uri(index, "")).is_some());

        for uri in [
            "https://example.com/1.svg".to_string(),
            format!("clvm://{index}"),
            format!("clvm:{index}/1.svg"),
            format!("clvm://{}/1.svg", index.to_string().to_uppercase()),
            format!("clvm://0x{index}/1.svg"),
            format!("clvm://{}/1.svg", &index.to_string()[2..]),
            uri(index, "a/b"),
            uri(index, "a?b"),
            uri(index, "a#b"),
            uri(index, "a%20b"),
            uri(index, "ü"),
        ] {
            assert_eq!(ClvmUri::parse(&uri), None, "{uri}");
        }
    }

    #[tokio::test]
    async fn fetches_a_file_that_a_program_makes() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let reader = ClvmReader::default();

        let program = publish(&test, page(&JOIN)?).await?;
        let one = publish(&test, page(b"one")?).await?;
        let two = publish(&test, page(b"two")?).await?;
        let index = publish(&test, index(&[&[program], &[one, two], &[two]])?).await?;

        let expected = b"name.svg|onetwo|two";
        let uris = [
            "https://example.com/name.svg".to_string(),
            uri(Bytes32::new([0xcd; 32]), "name.svg"),
            uri(index, "other.svg"),
            uri(index, "name.svg"),
        ];

        let ClvmFetch::Found(download) = fetch(&reader, &test, &uris, sha256(expected)).await
        else {
            panic!("the file wasn't found");
        };
        assert_eq!(download.blob, expected);
        assert_eq!(download.mime_type, "image/svg+xml");

        // A file is only used if it's the right one.
        let result = fetch(&reader, &test, &uris, Bytes32::default()).await;
        assert!(matches!(result, ClvmFetch::NotFound));

        // The program and its files are only requested once.
        test.state.lock().await.reset();
        let result = fetch(&reader, &test, &uris, sha256(expected)).await;
        assert!(matches!(result, ClvmFetch::Found(..)));

        Ok(())
    }

    #[tokio::test]
    async fn finishes_loading_if_nothing_waits_for_it() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let reader = ClvmReader::default();
        let genesis_challenge = test.sim.config().genesis_challenge;

        let program = publish(&test, page(&JOIN)?).await?;
        let index = publish(&test, index(&[&[program]])?).await?;

        let load = reader.view(&test.state, genesis_challenge, index);
        assert!(timeout(REQUEST_INTERVAL, load).await.is_err());

        // This waits for the load.
        drop(reader.loading.lock().await);
        assert!(matches!(
            reader.cache.lock().await.get((genesis_challenge, index)),
            Some(Ok(..))
        ));

        Ok(())
    }

    #[tokio::test]
    async fn remembers_what_is_missing_for_a_while() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let reader = ClvmReader::default();

        // This returns the name.
        let page = page(&[0x02])?;
        let mut allocator = Allocator::new();
        let ptr = page.to_clvm(&mut allocator)?;
        let puzzle_hash = tree_hash(&allocator, ptr).into();
        let unspent = test.sim.lock().await.new_coin(puzzle_hash, 0);
        let index = publish(&test, index(&[&[unspent.coin_id()]])?).await?;

        assert_eq!(error(&reader, &test, index).await, ClvmUriError::Missing);
        assert_eq!(
            error(&reader, &test, Bytes32::new([0xcd; 32])).await,
            ClvmUriError::Missing
        );

        // It isn't requested again now that it's there, until later.
        let spend = CoinSpend::new(unspent, page, Program::from(vec![0x80]));
        test.sim.lock().await.spend_coins(vec![spend], &[])?;
        assert_eq!(error(&reader, &test, index).await, ClvmUriError::Missing);

        tokio::time::pause();
        tokio::time::advance(MISSING_DELAY).await;
        tokio::time::resume();
        let uris = [uri(index, "1.svg")];
        let result = fetch(&reader, &test, &uris, sha256(b"1.svg")).await;
        assert!(matches!(result, ClvmFetch::Found(..)));

        Ok(())
    }

    #[tokio::test]
    async fn tries_again_later_without_peers() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let reader = ClvmReader::default();
        test.state.lock().await.reset();
        tokio::time::pause();

        let uris = [uri(Bytes32::new([0xcd; 32]), "1.svg")];
        let result = fetch(&reader, &test, &uris, Bytes32::default()).await;
        assert!(matches!(result, ClvmFetch::TryLater));

        // Other URIs have nothing to do with peers.
        let uris = ["https://example.com/1.svg".to_string()];
        let result = fetch(&reader, &test, &uris, Bytes32::default()).await;
        assert!(matches!(result, ClvmFetch::NotFound));

        Ok(())
    }

    #[tokio::test]
    async fn gives_up_on_coins_that_are_something_else() -> anyhow::Result<()> {
        const NO_REMARK: &str = "a coin doesn't have the remark";

        let test = TestWallet::new(0).await?;
        let reader = ClvmReader::default();

        let program = publish(&test, page(&JOIN)?).await?;
        let endless = publish(&test, page(&ENDLESS)?).await?;
        let not_a_program = publish(&test, page(&[0xff])?).await?;
        // `(q 1)`
        let list = publish(&test, page(&hex!("ff01ff0180"))?).await?;
        let not_bytes = publish(&test, puzzle([clvm_list!(1, "clvm-uri", "page", [1])])?).await?;

        let many_pages = vec![program; MAX_PAGES + 1];
        let mut many_files: Vec<&[Bytes32]> = vec![&[]; MAX_FILES + 2];
        let program = [program];
        many_files[0] = &program;

        for (puzzle, reason) in [
            (page(b"not an index")?, NO_REMARK),
            (
                puzzle([clvm_list!(1, "other", "index", [program[0]])])?,
                NO_REMARK,
            ),
            (
                puzzle([clvm_list!(1, "clvm-uri", "index", ["short"])])?,
                "the index doesn't name coins",
            ),
            (index(&[])?, "the index has no program"),
            (index(&[&many_pages])?, "there are too many pages"),
            (index(&many_files)?, "there are too many files"),
            (index(&[&[not_bytes]])?, "a page has no bytes"),
            (index(&[&[not_a_program]])?, "the program can't be read"),
            (index(&[&[endless]])?, "the program failed"),
            (index(&[&[list]])?, "the program returned a list"),
        ] {
            let index = publish(&test, puzzle).await?;
            assert_eq!(
                error(&reader, &test, index).await,
                ClvmUriError::Invalid(reason)
            );
        }

        // As many files as there may be.
        let index = publish(
            &test,
            index(
                &many_files[1..]
                    .iter()
                    .map(|_| &program[..])
                    .collect::<Vec<_>>(),
            )?,
        )
        .await?;
        let genesis_challenge = test.sim.config().genesis_challenge;
        let view = reader.view(&test.state, genesis_challenge, index).await;
        assert_eq!(view.unwrap().files.len(), MAX_FILES);

        Ok(())
    }

    #[tokio::test]
    async fn limits_the_size_of_files() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let reader = ClvmReader::default();

        let page_size = MAX_SIZE / 40;
        let page = publish(&test, page(&vec![7; page_size])?).await?;
        let index = publish(&test, index(&[&[page; 41]])?).await?;
        assert_eq!(
            error(&reader, &test, index).await,
            ClvmUriError::Invalid("the files are too large")
        );

        // `(concat 5 5)`, which costs too much for a file of this size.
        let view = ClvmView {
            program: hex!("ff0eff05ff0580").to_vec(),
            files: vec![vec![7; MAX_SIZE / 2]],
        };
        assert_eq!(
            view.draw(""),
            Err(ClvmUriError::Invalid("the program failed"))
        );

        Ok(())
    }

    #[test]
    fn reads_a_program_in_only_one_form() {
        // The path 5 is the first file, and has two more ways to be written that aren't allowed.
        for (program, expected) in [("05", true), ("8105", false), ("0505", false)] {
            let view = ClvmView {
                program: hex::decode(program).unwrap(),
                files: vec![b"file".to_vec()],
            };
            assert_eq!(view.draw("").is_ok(), expected, "{program}");
        }
    }

    #[test]
    fn runs_only_what_every_reader_knows() {
        let draw = |program: &str, file: usize| {
            ClvmView {
                program: hex::decode(program).unwrap(),
                files: vec![vec![0x41; file]],
            }
            .draw("")
            .ok()
        };

        // `(strlen (/ 5 (q . 1)))`, with numbers that are as long as they may be, and longer.
        let divide = "ff0dffff13ff05ffff01018080";
        assert_eq!(draw(divide, 1024), Some(vec![4, 0]));
        assert_eq!(draw(divide, 1025), None);

        // `(strlen (+ 5 (q . 1)))`
        let add = "ff0dffff10ff05ffff01018080";
        assert_eq!(draw(add, 1025), Some(vec![4, 1]));

        // `(i (q . 1) (q . "ok") (q 62 5))` never runs `keccak256`, which is 62, but `(62 5)` does.
        assert_eq!(
            draw("ff03ffff0101ffff01826f6bffff01ff3eff058080", 1),
            Some(b"ok".to_vec())
        );
        assert_eq!(draw("ff3eff0580", 1), None);

        // `(coinid (q . 32 zeros) (q . 32 zeros) (q . 1))`
        let zeros = format!("ffff01a0{}", "00".repeat(32));
        assert_eq!(draw(&format!("ff30{zeros}{zeros}ffff010180"), 1), None);

        // `(softfork (q . 161) (q . 0) (q (q . 0)) (q . 0))`
        assert_eq!(
            draw("ff24ffff018200a1ffff0180ffff01ff0180ffff018080", 1),
            None
        );
    }

    #[test]
    fn a_puzzle_that_has_to_run_says_nothing() -> anyhow::Result<()> {
        // It could say anything, depending on its solution.
        let mut allocator = Allocator::new();
        let puzzle = Program::from(vec![0x01]).to_clvm(&mut allocator)?;
        assert!(find_remark(&allocator, puzzle, b"index").is_err());

        let quoted = clvm_quote!([clvm_list!(1, "clvm-uri", "index")]).to_clvm(&mut allocator)?;
        assert!(find_remark(&allocator, quoted, b"index").is_ok());

        let (_, conditions) = allocator.next(quoted).unwrap();
        let two = allocator.new_small_number(2)?;
        let not_quoted = allocator.new_pair(two, conditions)?;
        assert!(find_remark(&allocator, not_quoted, b"index").is_err());

        Ok(())
    }

    #[test]
    fn keeps_what_was_used_last() {
        let view = |size| {
            Ok(Arc::new(ClvmView {
                program: vec![0; size],
                files: Vec::new(),
            }))
        };
        let id = |byte| (Bytes32::default(), Bytes32::new([byte; 32]));
        let mut cache = Cache::default();

        for byte in 0..4 {
            cache.insert(id(byte), view(MAX_SIZE));
        }
        assert!(cache.get(id(0)).is_some());

        // Failures don't take the place of anything.
        for byte in 10..20 {
            cache.insert(id(byte), Err(ClvmUriError::Missing));
        }
        assert_eq!(cache.views.len(), 4);

        cache.insert(id(4), view(1));
        assert!(cache.get(id(0)).is_some());
        assert!(cache.get(id(1)).is_none());
        assert_eq!(cache.views.len(), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn remembers_failures_for_their_time() {
        let key = (Bytes32::default(), Bytes32::default());
        let other_network = (Bytes32::new([1; 32]), Bytes32::default());
        let mut cache = Cache::default();

        for (error, delay) in [
            (ClvmUriError::NoAnswer, NO_ANSWER_DELAY),
            (ClvmUriError::Missing, MISSING_DELAY),
        ] {
            cache.insert(key, Err(error));
            assert!(cache.get(other_network).is_none());
            tokio::time::advance(delay.saturating_sub(Duration::from_millis(1))).await;
            assert_eq!(cache.get(key), Some(Err(error)));
            tokio::time::advance(Duration::from_millis(1)).await;
            assert_eq!(cache.get(key), None);
        }

        cache.insert(key, Err(ClvmUriError::Invalid("")));
        tokio::time::advance(MISSING_DELAY * 2).await;
        assert!(cache.get(key).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn spreads_out_requests() {
        let mut pace = Pace::default();
        let start = Instant::now();
        assert_eq!(pace.next(), start);
        assert_eq!(pace.next(), start + REQUEST_INTERVAL);
        assert_eq!(pace.next(), start + REQUEST_INTERVAL * 2);

        // Time without requests isn't made up for.
        tokio::time::advance(REQUEST_INTERVAL * 10).await;
        let now = Instant::now();
        assert_eq!(pace.next(), now);
        assert_eq!(pace.next(), now + REQUEST_INTERVAL);
    }

    #[tokio::test]
    async fn asks_another_peer_if_one_lies() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let genesis_challenge = test.sim.config().genesis_challenge;

        let program = publish(&test, page(&JOIN)?).await?;
        let index = publish(&test, index(&[&[program]])?).await?;
        let honest = test.state.lock().await.acquire_peer().unwrap();
        let coin = honest.fetch_coin(program, genesis_challenge).await?.coin;
        let wrong = CoinSpend::new(coin, page(b"wrong")?, Program::from(vec![0x80]));
        let lying = honest.with_pending(HashMap::new(), HashMap::from([(program, wrong)]));

        let mut pace = Pace::default();
        let peers = [lying.clone(), honest];
        let view = load_view(&mut pace, &peers, genesis_challenge, index).await;
        assert_eq!(view.unwrap().program, JOIN);

        assert_eq!(
            load_view(&mut pace, &[lying], genesis_challenge, index).await,
            Err(ClvmUriError::NoAnswer)
        );

        Ok(())
    }

    #[tokio::test]
    async fn refuses_a_coin_that_is_not_the_one_of_the_uri() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let genesis_challenge = test.sim.config().genesis_challenge;
        let coin_id = publish(&test, page(b"other")?).await?;

        let peer = test.state.lock().await.acquire_peer().unwrap();
        let state = peer.fetch_coin(coin_id, genesis_challenge).await?;
        assert!(SpentCoin::new(state, coin_id).is_ok());

        // Another peer may have the right one.
        assert_eq!(
            SpentCoin::new(state, Bytes32::default()).unwrap_err(),
            ClvmUriError::NoAnswer
        );

        Ok(())
    }

    #[tokio::test]
    async fn requests_a_page_once_that_is_used_many_times() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let genesis_challenge = test.sim.config().genesis_challenge;

        let program = publish(&test, page(&[0x05])?).await?;
        let one = publish(&test, page(b"one")?).await?;
        let two = publish(&test, page(b"two")?).await?;
        let index = publish(&test, index(&[&[program], &[one, two, one], &[two]])?).await?;

        let mut pace = Pace::default();
        let start = Instant::now();
        let peers = [test.state.lock().await.acquire_peer().unwrap()];
        let view = load_view(&mut pace, &peers, genesis_challenge, index).await;
        assert_eq!(
            view.unwrap().files,
            [b"onetwoone".to_vec(), b"two".to_vec()]
        );

        // The index coin, its puzzle, the states of the pages, and the puzzles of three of them.
        assert!(pace.next_request.unwrap() < start + REQUEST_INTERVAL * 8);

        Ok(())
    }

    #[tokio::test]
    async fn refuses_a_puzzle_that_is_not_the_one_of_the_coin() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let genesis_challenge = test.sim.config().genesis_challenge;
        let coin_id = publish(&test, page(b"right")?).await?;

        let peer = test.state.lock().await.acquire_peer().unwrap();
        let spent = SpentCoin::new(peer.fetch_coin(coin_id, genesis_challenge).await?, coin_id)?;
        assert_eq!(read_puzzle(&peer, spent, parse_page).await?, b"right");

        // The coin id is the one that was asked for, but the puzzle is another.
        let wrong = CoinSpend::new(spent.coin, page(b"wrong")?, Program::from(vec![0x80]));
        let lying = peer.with_pending(HashMap::new(), HashMap::from([(coin_id, wrong)]));
        assert_eq!(
            read_puzzle(&lying, spent, parse_page).await,
            Err(ClvmUriError::NoAnswer)
        );

        Ok(())
    }
}
