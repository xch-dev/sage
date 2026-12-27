use chia_wallet_sdk::{
    chia::puzzle_types::{
        LineageProof, Proof,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
        singleton::{SingletonArgs, SingletonSolution},
    },
    clvm_traits::clvm_quote,
    driver::encode_offer,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    test::PeerSimulator,
};
use futures_util::FutureExt;
use sage_database::OfferRow;
use test_log::test;

use crate::{WalletPeer, quoted_spend, slow_peer};

use super::*;

// A singleton whose inner puzzle returns its solution as the conditions.
fn singleton_spend(
    parent_parent: Bytes32,
    parent_amount: u64,
    conditions: Conditions,
) -> anyhow::Result<CoinSpend> {
    let mut ctx = SpendContext::new();
    let inner = ctx.alloc(&1)?;
    let inner_hash = ctx.tree_hash(inner).into();
    let puzzle = ctx.curry(SingletonArgs::new(Bytes32::new([1; 32]), inner))?;
    let parent = Coin::new(parent_parent, ctx.tree_hash(puzzle).into(), parent_amount);
    let solution = SingletonSolution {
        lineage_proof: Proof::Lineage(LineageProof {
            parent_parent_coin_info: parent.parent_coin_info,
            parent_inner_puzzle_hash: inner_hash,
            parent_amount,
        }),
        amount: 1,
        inner_solution: if conditions.iter().any(Condition::is_melt_singleton) {
            conditions
        } else {
            conditions.create_coin(inner_hash, 1, Memos::None)
        },
    };
    Ok(CoinSpend::new(
        Coin::new(parent.coin_id(), parent.puzzle_hash, 1),
        ctx.serialize(&puzzle)?,
        ctx.serialize(&solution)?,
    ))
}

fn settlement_spend(ctx: &mut SpendContext, coin: Coin) -> anyhow::Result<CoinSpend> {
    let solution = SettlementPaymentsSolution::new(vec![NotarizedPayment::new(
        [4; 32].into(),
        vec![Payment::new([5; 32].into(), coin.amount, Memos::None)],
    )]);
    Ok(SettlementLayer.construct_coin_spend(ctx, coin, solution)?)
}

async fn saved_status(queue: &OfferQueue, offer: &SpendBundle) -> anyhow::Result<OfferStatus> {
    Ok(queue.db.offer(offer.name()).await?.unwrap().status)
}

async fn active_offer_queue(
    peer: &WalletPeer,
    offers: &[&SpendBundle],
    expiration_height: Option<u32>,
) -> anyhow::Result<OfferQueue> {
    let pool = sqlx::SqlitePool::connect("sqlite::memory:").await?;
    sqlx::migrate!("../../migrations").run(&pool).await?;
    let db = Database::new(pool);
    let mut tx = db.tx().await?;
    for offer in offers {
        tx.insert_offer(OfferRow {
            offer_id: offer.name(),
            encoded_offer: encode_offer(offer)?,
            expiration_height,
            expiration_timestamp: None,
            fee: 0,
            status: OfferStatus::Active,
            inserted_timestamp: 0,
        })
        .await?;
    }
    tx.commit().await?;
    let mut state = PeerState::default();
    state.add_peer_at(peer.socket_addr().ip(), peer.clone());
    let (sender, _) = mpsc::channel(1);
    Ok(OfferQueue::new(
        db,
        TESTNET11_CONSTANTS.genesis_challenge,
        Arc::new(Mutex::new(state)),
        sender,
    ))
}

#[test(tokio::test)]
async fn test_fast_forwarded_singleton_settlement() -> anyhow::Result<()> {
    let sim = PeerSimulator::with_mempool().await?;
    let peer = WalletPeer::new(sim.connect().await?);
    let mut ctx = SpendContext::new();
    let payment = quoted_spend(
        Bytes32::new([3; 32]),
        900,
        Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 900, Memos::None),
    )?;
    let bundle = |conditions| -> anyhow::Result<_> {
        Ok(SpendBundle::new(
            vec![
                payment.clone(),
                singleton_spend([2; 32].into(), 1, conditions)?,
            ],
            Signature::default(),
        ))
    };
    // These three offers create the same settlement coin. Only the singleton
    // solution distinguishes the one taken from the one with a later deadline.
    let taken = bundle(Conditions::new().assert_before_height_absolute(100))?;
    let other = bundle(Conditions::new().assert_before_height_absolute(200))?;
    let original = taken.coin_spends[1].coin;
    let bound = bundle(Conditions::new().assert_my_coin_id(original.coin_id()))?;
    let fixed = quoted_spend(
        [6; 32].into(),
        900,
        Conditions::new()
            .assert_concurrent_spend(original.coin_id())
            .create_coin(SETTLEMENT_PAYMENT_HASH.into(), 900, Memos::None),
    )?;
    sim.lock().await.insert_coin(fixed.coin);
    let concurrent_bound = SpendBundle::new(
        vec![fixed, taken.coin_spends[1].clone()],
        Signature::default(),
    );
    let mut queue =
        active_offer_queue(&peer, &[&taken, &other, &bound, &concurrent_bound], None).await?;

    sim.lock().await.insert_coin(original);
    sim.lock().await.insert_coin(payment.coin);
    // This matches the other offer's solution, but in an earlier block.
    let roll = other.coin_spends[1].clone();
    let mut tip = original;
    for _ in 0..2 {
        let ack = peer
            .send_transaction(SpendBundle::new(vec![roll.clone()], Signature::default()))
            .await?;
        assert_eq!(ack.status, 1, "{ack:?}");
        sim.farm_block(1).await;
        tip = Coin::new(tip.coin_id(), tip.puzzle_hash, tip.amount);
    }
    queue.process_batch().await?;
    for offer in [&taken, &other] {
        assert_eq!(saved_status(&queue, offer).await?, OfferStatus::Active);
    }
    assert_eq!(saved_status(&queue, &bound).await?, OfferStatus::Cancelled);
    assert_eq!(
        saved_status(&queue, &concurrent_bound).await?,
        OfferStatus::Cancelled
    );

    let offer = Offer::from_spend_bundle(&mut ctx, &taken)?;
    let settlement = OfferSettlement::new(
        &offer,
        &offer.cancellable_coin_spends()?,
        TESTNET11_CONSTANTS.genesis_challenge,
    )?;
    let states = peer
        .fetch_coins(settlement.coin_ids().collect(), queue.genesis_challenge)
        .await?
        .into_iter()
        .map(|s| (s.coin.coin_id(), s))
        .collect();
    // The offer summary may ask a peer behind the coin states for the singleton's child.
    let behind = PeerSimulator::new().await?;
    let stale = WalletPeer::new(behind.connect().await?);
    assert!(
        settlement
            .status(&stale, &states, &mut OfferLookup::default())
            .await
            .is_err()
    );
    assert_eq!(
        settlement
            .status_on_peers(&[stale, peer.clone()], &states, 3)
            .await?,
        None
    );

    // A different rollover in the settlement block must not mask the take.
    let parent = peer
        .fetch_coin(tip.parent_coin_info, queue.genesis_challenge)
        .await?
        .coin;
    let concurrent = singleton_spend(parent.parent_coin_info, 1, Conditions::new())?;
    let ack = peer
        .send_transaction(SpendBundle::new(vec![concurrent], Signature::default()))
        .await?;
    assert_eq!(ack.status, 1, "{ack:?}");
    let first_in_block = tip;
    tip = Coin::new(tip.coin_id(), tip.puzzle_hash, tip.amount);
    let check = settlement;
    // Submit the unchanged offer. The node rewrites the singleton's lineage.
    let settlement = offer.offered_coins().xch[0];
    let take = settlement_spend(&mut ctx, settlement)?;

    let ack = peer
        .send_transaction(offer.take(SpendBundle::new(vec![take], Signature::default())))
        .await?;
    assert_eq!(ack.status, 1, "{ack:?}");
    sim.farm_block(1).await;
    let genesis = queue.genesis_challenge;
    let current = peer.fetch_coin(tip.coin_id(), genesis).await?;
    let settled = peer.fetch_coin(settlement.coin_id(), genesis).await?;
    assert_eq!(current.spent_height, settled.created_height);
    assert_eq!(
        peer.fetch_coin(first_in_block.coin_id(), genesis)
            .await?
            .spent_height,
        settled.created_height
    );
    let confirmed = peer.fetch_coin_spend(tip.coin_id(), genesis).await?;
    assert_ne!(taken.coin_spends[1].solution, confirmed.solution);

    // Settlement and a subsequent melt can happen between the initial
    // batch and looking up the descendants. Retry an outdated snapshot.
    let change = singleton_spend(tip.parent_coin_info, 1, Conditions::new().melt_singleton())?;
    let ack = peer
        .send_transaction(SpendBundle::new(vec![change], Signature::default()))
        .await?;
    assert_eq!(ack.status, 1, "{ack:?}");
    sim.farm_block(1).await;
    assert!(
        check
            .status(&peer, &states, &mut OfferLookup::default())
            .await
            .is_err(),
        "outdated snapshot"
    );

    // An offer requiring both the ancestor and the tip spends cannot use
    // the single confirmed solution as evidence for both of them.
    let mut extra = taken.clone();
    extra.coin_spends.push(confirmed);
    let mut extra_queue = active_offer_queue(&peer, &[&extra], None).await?;
    extra_queue.process_batch().await?;
    assert_eq!(
        saved_status(&extra_queue, &extra).await?,
        OfferStatus::Cancelled
    );

    queue.process_batch().await?;
    assert_eq!(saved_status(&queue, &taken).await?, OfferStatus::Completed);
    assert_eq!(saved_status(&queue, &other).await?, OfferStatus::Cancelled);

    // A rollback after reading the fixed payment must also invalidate the
    // snapshot. Keep its already-read solution for the first comparison.
    let settled_states = peer
        .fetch_coins(check.coin_ids().collect(), genesis)
        .await?
        .into_iter()
        .map(|s| (s.coin.coin_id(), s))
        .collect();
    sim.lock().await.revert_blocks(2);
    let rolled_back = peer.with_pending(
        HashMap::new(),
        HashMap::from([(payment.coin.coin_id(), payment)]),
    );
    assert!(
        check
            .status(&rolled_back, &settled_states, &mut OfferLookup::default())
            .await
            .is_err(),
        "rolled back snapshot"
    );
    Ok(())
}

#[test(tokio::test)]
async fn test_singleton_puzzle_restored_before_settlement() -> anyhow::Result<()> {
    let sim = PeerSimulator::new().await?;
    let peer = WalletPeer::new(sim.connect().await?);
    let mut ctx = SpendContext::new();
    let inner = ctx.alloc(&1)?;
    let hash = ctx.tree_hash(inner).into();
    let alternate = ctx.alloc(&clvm_quote!(Conditions::new().create_coin(
        hash,
        1,
        Memos::None
    )))?;
    let alternate_hash = ctx.tree_hash(alternate).into();
    // A take on the original coin, or one after returning to the original
    // puzzle. Only the final coin and its parent are used in a rewrite.
    for restored in [false, true] {
        let mut grandparent = Bytes32::new([if restored { 5 } else { 6 }; 32]);
        let spend = singleton_spend(grandparent, 1, Conditions::new().assert_height_absolute(0))?;
        let payment = quoted_spend(
            grandparent,
            900,
            Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 900, Memos::None),
        )?;
        let bundle = SpendBundle::new(vec![payment.clone(), spend.clone()], Signature::default());
        let mut queue = active_offer_queue(&peer, &[&bundle], None).await?;
        let mut coin = spend.coin;
        sim.lock().await.insert_coin(coin);
        sim.lock().await.insert_coin(payment.coin);
        if restored {
            for (parent_hash, puzzle, next) in [
                (hash, inner, alternate_hash),
                (hash, alternate, hash),
                (alternate_hash, inner, hash),
            ] {
                let reveal = ctx.curry(SingletonArgs::new(Bytes32::new([1; 32]), puzzle))?;
                let solution = SingletonSolution {
                    lineage_proof: Proof::Lineage(LineageProof {
                        parent_parent_coin_info: grandparent,
                        parent_inner_puzzle_hash: parent_hash,
                        parent_amount: 1,
                    }),
                    amount: 1,
                    inner_solution: Conditions::new().create_coin(next, 1, Memos::None),
                };
                let roll = CoinSpend::new(coin, ctx.serialize(&reveal)?, ctx.serialize(&solution)?);
                sim.lock().await.spend_coins(vec![roll], &[])?;
                queue.process_batch().await?;
                assert_eq!(saved_status(&queue, &bundle).await?, OfferStatus::Active);
                grandparent = coin.parent_coin_info;
                coin = peer
                    .try_fetch_singleton_child(coin.coin_id())
                    .await?
                    .unwrap()
                    .coin;
            }
        }
        let actual = singleton_spend(grandparent, 1, Conditions::new().assert_height_absolute(0))?;
        assert_eq!(actual.coin, coin);
        let settle = settlement_spend(
            &mut ctx,
            Coin::new(payment.coin.coin_id(), SETTLEMENT_PAYMENT_HASH.into(), 900),
        )?;
        sim.lock()
            .await
            .spend_coins(vec![payment, actual, settle], &[])?;
        queue.process_batch().await?;
        assert_eq!(
            saved_status(&queue, &bundle).await?,
            OfferStatus::Completed,
            "restored {restored}"
        );
    }
    Ok(())
}

#[test(tokio::test)]
async fn test_singleton_no_longer_forwardable() -> anyhow::Result<()> {
    let sim = PeerSimulator::new().await?;
    let peer = WalletPeer::new(sim.connect().await?);
    // A melt ends the lineage. A different amount in the original lineage
    // proof prevents the node from rewriting the spend in the first place.
    for (amount, melt) in [(1, true), (3, false)] {
        let spend = singleton_spend([2; 32].into(), amount, Conditions::new())?;
        let payment = quoted_spend(
            [3; 32].into(),
            1000,
            Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 900, Memos::None),
        )?;
        sim.lock().await.insert_coin(payment.coin);
        let offer = SpendBundle::new(vec![payment, spend.clone()], Signature::default());
        let mut queue = active_offer_queue(&peer, &[&offer], None).await?;
        let conditions = if melt {
            Conditions::new().melt_singleton()
        } else {
            Conditions::new()
        };
        let roll = singleton_spend([2; 32].into(), amount, conditions)?;
        sim.lock().await.insert_coin(spend.coin);
        sim.lock().await.spend_coins(vec![roll], &[])?;
        if melt {
            // A different height across peer lookups is inconclusive even
            // when the second peer reports no successor.
            let parsed = Offer::from_spend_bundle(&mut Allocator::new(), &offer)?;
            let check = OfferSettlement::new(
                &parsed,
                &parsed.cancellable_coin_spends()?,
                queue.genesis_challenge,
            )?;
            let id = spend.coin.coin_id();
            let mut states = peer
                .fetch_coins(check.coin_ids().collect(), queue.genesis_challenge)
                .await?
                .into_iter()
                .map(|state| (state.coin.coin_id(), state))
                .collect::<HashMap<_, _>>();
            let old = states.get_mut(&id).unwrap();
            old.spent_height = old.spent_height.map(|height| height + 1);
            assert!(matches!(
                check
                    .status(&peer, &states, &mut OfferLookup::default())
                    .await,
                Err(WalletError::PeerMisbehaved)
            ));
        }
        queue.process_batch().await?;
        assert_eq!(
            saved_status(&queue, &offer).await?,
            OfferStatus::Cancelled,
            "parent amount {amount}"
        );
    }
    Ok(())
}

#[test(tokio::test)]
async fn test_settlement_parent_is_bound() -> anyhow::Result<()> {
    let sim = PeerSimulator::new().await?;
    let peer = WalletPeer::new(sim.connect().await?);
    // The taker's spend of the settlement coin commits to its parent id.
    let maker = singleton_spend(
        [2; 32].into(),
        1,
        Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 2, Memos::None),
    )?;
    let funding = quoted_spend([3; 32].into(), 2, Conditions::new())?;
    sim.lock().await.insert_coin(funding.coin);
    sim.lock().await.insert_coin(maker.coin);
    let offer = SpendBundle::new(vec![funding, maker], Signature::default());
    let mut queue = active_offer_queue(&peer, &[&offer], None).await?;
    let roll = singleton_spend([2; 32].into(), 1, Conditions::new())?;
    sim.lock().await.spend_coins(vec![roll], &[])?;
    queue.process_batch().await?;
    assert_eq!(saved_status(&queue, &offer).await?, OfferStatus::Cancelled);
    Ok(())
}

#[test(tokio::test)]
async fn test_singleton_offer_deadline_during_lookup() -> anyhow::Result<()> {
    let sim = PeerSimulator::new().await?;
    let peer = WalletPeer::new(sim.connect().await?);
    let spend = singleton_spend(
        [2; 32].into(),
        1,
        Conditions::new().assert_before_height_absolute(100),
    )?;
    let offer = SpendBundle::new(vec![spend.clone()], Signature::default());
    let mut queue = active_offer_queue(&peer, &[&offer], Some(100)).await?;
    let state = queue.state.clone();
    let mut chain = sim.lock().await;
    chain.insert_coin(spend.coin);
    chain.spend_coins(vec![spend], &[])?;
    // Hold the simulator while the queue requests its snapshot. A deadline
    // crossed during the request must wait for a fresh snapshot.
    {
        let mut batch = Box::pin(queue.process_batch());
        tokio::select! {
            result = &mut batch => panic!("expected a pending coin lookup, got {result:?}"),
            () = async { while !peer.has_outstanding_request() { tokio::task::yield_now().await; } } => {},
        }
        state
            .lock()
            .await
            .update_peak(peer.socket_addr().ip(), 100, Bytes32::default());
        drop(chain);
        batch.await?;
    }
    assert_eq!(saved_status(&queue, &offer).await?, OfferStatus::Active);
    queue.process_batch().await?;
    assert_eq!(saved_status(&queue, &offer).await?, OfferStatus::Expired);
    Ok(())
}

#[test(tokio::test)]
async fn test_singleton_uses_offer_network() -> anyhow::Result<()> {
    let sim = PeerSimulator::new().await?;
    let peer = WalletPeer::new(sim.connect().await?);
    let roll = singleton_spend([2; 32].into(), 1, Conditions::new())?;
    // The mainnet signature suffix is ordinary message data on Testnet11.
    let pk = SecretKey::from_seed(&[42; 32]).public_key();
    let payment = quoted_spend(
        [3; 32].into(),
        1000,
        Conditions::new()
            .with(AggSigUnsafe::new(
                pk,
                MAINNET_CONSTANTS.genesis_challenge.to_vec().into(),
            ))
            .create_coin(SETTLEMENT_PAYMENT_HASH.into(), 900, Memos::None),
    )?;
    let bundle = SpendBundle::new(vec![payment, roll.clone()], Signature::default());
    let mut queue = active_offer_queue(&peer, &[&bundle], None).await?;
    sim.lock().await.insert_coin(roll.coin);
    sim.lock().await.spend_coins(vec![roll], &[])?;
    queue.process_batch().await?;
    assert_eq!(saved_status(&queue, &bundle).await?, OfferStatus::Active);
    Ok(())
}

#[test(tokio::test)]
async fn test_late_singleton_match_in_one_block() -> anyhow::Result<()> {
    let sim = PeerSimulator::new().await?;
    let genesis = TESTNET11_CONSTANTS.genesis_challenge;
    let payment = quoted_spend(
        [3; 32].into(),
        900,
        Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 900, Memos::None),
    )?;
    let make = |parent| singleton_spend(parent, 1, Conditions::new().assert_height_absolute(0));
    let mut parent = Bytes32::new([2; 32]);
    let original = make(parent)?;
    let bundle = SpendBundle::new(
        vec![payment.clone(), original.clone()],
        Signature::default(),
    );
    let mut ctx = SpendContext::new();
    let offer = Offer::from_spend_bundle(&mut ctx, &bundle)?;
    let check = OfferSettlement::new(&offer, &offer.cancellable_coin_spends()?, genesis)?;
    let take = settlement_spend(&mut ctx, offer.offered_coins().xch[0])?;
    let mut chain = sim.lock().await;
    chain.insert_coin(original.coin);
    chain.insert_coin(payment.coin);
    let mut spends = vec![payment, take];
    // Every intermediate spend has the right height and the wrong solution.
    for _ in 0..275 {
        let roll = singleton_spend(parent, 1, Conditions::new())?;
        parent = roll.coin.parent_coin_info;
        spends.push(roll);
    }
    spends.push(make(parent)?);
    chain.spend_coins(spends, &[])?;
    drop(chain);

    let (peer, _receiver) = slow_peer(&sim).await?;
    let peer = WalletPeer::new(peer);
    let states = peer
        .fetch_coins(check.coin_ids().collect(), genesis)
        .await?
        .into_iter()
        .map(|s| (s.coin.coin_id(), s))
        .collect();
    // The replies take over 30 seconds on slow_peer. Advance in small
    // increments so the simulator can service each request over the socket.
    tokio::time::pause();
    let mut lookup = OfferLookup::default();
    let status = tokio::select! {
        result = check.status(&peer, &states, &mut lookup) => result?,
        () = async { loop { tokio::time::advance(Duration::from_millis(1)).await; } } => unreachable!(),
    };
    assert_eq!(status, Some(OfferStatus::Completed));
    Ok(())
}

#[test(tokio::test)]
async fn test_deep_singleton_lineage() -> anyhow::Result<()> {
    let sim = PeerSimulator::new().await?;
    let spend = singleton_spend([2; 32].into(), 1, Conditions::new())?;
    let bundle = SpendBundle::new(vec![spend.clone()], Signature::default());
    let offer = Offer::from_spend_bundle(&mut Allocator::new(), &bundle)?;
    let settlement = OfferSettlement::new(
        &offer,
        &offer.cancellable_coin_spends()?,
        TESTNET11_CONSTANTS.genesis_challenge,
    )?;

    let mut roll = spend;
    {
        let mut chain = sim.lock().await;
        chain.insert_coin(roll.coin);
        for _ in 0..97 {
            let parent = roll.coin;
            chain.spend_coins(vec![roll], &[])?;
            roll = singleton_spend(parent.parent_coin_info, 1, Conditions::new())?;
        }
    }
    let (peer, _receiver) = slow_peer(&sim).await?;
    let peer = WalletPeer::new(peer);
    let states = peer
        .fetch_coins(
            settlement.coin_ids().collect(),
            TESTNET11_CONSTANTS.genesis_challenge,
        )
        .await?
        .into_iter()
        .map(|s| (s.coin.coin_id(), s))
        .collect();
    let mut lookup = OfferLookup::default();
    // One request per generation would take over 10 seconds on slow_peer.
    let status = tokio::time::timeout(
        Duration::from_secs(5),
        settlement.status(&peer, &states, &mut lookup),
    )
    .await??;
    assert_eq!(status, None);
    assert_eq!(
        settlement
            .status(&peer, &states, &mut lookup)
            .now_or_never()
            .expect("a repeated lookup in the same batch needs no network requests")?,
        None
    );
    let tip = singleton_spend(
        roll.coin.parent_coin_info,
        1,
        Conditions::new().melt_singleton(),
    )?;
    // Melt the live tip after the first batch.
    sim.lock().await.spend_coins(vec![roll], &[])?;
    sim.lock().await.spend_coins(vec![tip], &[])?;
    assert_eq!(
        settlement
            .status(&peer, &states, &mut OfferLookup::default())
            .await?,
        Some(OfferStatus::Cancelled)
    );
    Ok(())
}
