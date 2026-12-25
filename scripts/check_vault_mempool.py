"""Submits what Sage's vault tests signed to chia-blockchain's own mempool.

Nodes move a vault's spend to its newest coin, which the simulator in the tests doesn't do. This
checks that they accept what Sage expects to work, and that nothing Sage signed for a vault can be
used again. It isn't part of CI, since it needs chia-blockchain.

    python3 -m venv /tmp/chia && /tmp/chia/bin/pip install chia-blockchain
    export SAGE_VAULT_RECORDS=/tmp/vault-records
    cargo test -p sage-wallet --lib vault::
    /tmp/chia/bin/python scripts/check_vault_mempool.py

Every record is a file with these lines:

    time <timestamp>
    coin <parent> <puzzle hash> <amount> <created height> <spent height, or ->
    push <accept or reject> <spend bundle>
"""

import asyncio
import logging
import os
import sys
import tempfile
from collections import defaultdict
from dataclasses import dataclass
from hashlib import sha256
from pathlib import Path

from chia.consensus.default_constants import DEFAULT_CONSTANTS
from chia.full_node.coin_store import CoinStore
from chia.full_node.hint_store import HintStore
from chia.full_node.mempool_manager import MempoolManager
from chia.util.db_wrapper import DBWrapper2
from chia.util.inline_executor import InlineExecutor
from chia_rs import Coin, SpendBundle
from chia_rs.sized_bytes import bytes32
from chia_rs.sized_ints import uint32, uint64

TESTNET11 = bytes32.fromhex("37a90eb5185a9c4439a91ddc98bbadce7b4feba060d50116a067de66bf236615")


def signature_domain(opcode: int) -> bytes32:
    return bytes32(sha256(TESTNET11 + bytes([opcode])).digest())


CONSTANTS = DEFAULT_CONSTANTS.replace(
    GENESIS_CHALLENGE=TESTNET11,
    AGG_SIG_ME_ADDITIONAL_DATA=TESTNET11,
    AGG_SIG_PARENT_ADDITIONAL_DATA=signature_domain(43),
    AGG_SIG_PUZZLE_ADDITIONAL_DATA=signature_domain(44),
    AGG_SIG_AMOUNT_ADDITIONAL_DATA=signature_domain(45),
    AGG_SIG_PUZZLE_AMOUNT_ADDITIONAL_DATA=signature_domain(46),
    AGG_SIG_PARENT_AMOUNT_ADDITIONAL_DATA=signature_domain(47),
    AGG_SIG_PARENT_PUZZLE_ADDITIONAL_DATA=signature_domain(48),
)


@dataclass
class Peak:
    height: uint32
    timestamp: uint64

    @property
    def header_hash(self) -> bytes32:
        return bytes32(self.height.to_bytes(32, "big"))

    @property
    def prev_transaction_block_height(self) -> uint32:
        return uint32(self.height - 1)

    @property
    def prev_transaction_block_hash(self) -> bytes32:
        return bytes32(int(self.height - 1).to_bytes(32, "big"))

    @property
    def is_transaction_block(self) -> bool:
        return True


async def submit(path: Path, folder: str) -> tuple[bool, bool, str]:
    """Returns whether the transaction should be accepted, whether it was, and what happened."""
    timestamp = 0
    coins: dict[bytes32, Coin] = {}
    created: dict[int, list[Coin]] = defaultdict(list)
    spent: dict[int, list[bytes32]] = defaultdict(list)
    expected = ""
    bundle = None

    for line in path.read_text().splitlines():
        kind, *values = line.split()

        if kind == "time":
            timestamp = int(values[0])
        elif kind == "coin":
            parent, puzzle_hash, amount, created_height, spent_height = values
            coin = Coin(bytes32.fromhex(parent), bytes32.fromhex(puzzle_hash), uint64(int(amount)))
            coins[coin.name()] = coin
            created[int(created_height)].append(coin)
            if spent_height != "-":
                spent[int(spent_height)].append(coin.name())
        elif kind == "push":
            expected = values[0]
            bundle = SpendBundle.from_bytes(bytes.fromhex(values[1]))

    assert bundle is not None, path

    def is_same_as_parent(coin: Coin) -> bool:
        parent = coins.get(coin.parent_coin_info)
        return parent is not None and (parent.puzzle_hash, parent.amount) == (
            coin.puzzle_hash,
            coin.amount,
        )

    async with DBWrapper2.managed(Path(folder) / "chain.db", reader_count=1, db_version=2) as db:
        store = await CoinStore.create(db)
        await HintStore.create(db)

        # Heights are shifted by one, because the simulator can start at 0.
        peak_height = max([0, *created, *spent]) + 1

        for height in range(1, peak_height + 1):
            # Every block has rewards, which don't matter here.
            rewards = [
                Coin(bytes32(height.to_bytes(32, "big")), bytes32([i] * 32), uint64(1))
                for i in (1, 2)
            ]
            additions = [(c.name(), c, is_same_as_parent(c)) for c in created[height - 1]]
            await store.new_block(
                uint32(height),
                # The records don't have block times, so every coin counts as old.
                uint64(height),
                rewards,
                additions,
                spent[height - 1],
            )

        async def get_coin_records(coin_ids):
            return await store.get_coin_records(coin_ids)

        mempool = MempoolManager(
            get_coin_records,
            store.get_unspent_lineage_info_for_puzzle_hash,
            CONSTANTS,
            InlineExecutor(),
            validation_timeout=30,
        )
        peak = Peak(uint32(peak_height), uint64(timestamp))
        await mempool.new_peak(peak, None)

        try:
            conditions = await mempool.pre_validate_spendbundle(bundle)
            info = await mempool.add_spend_bundle(bundle, conditions, bundle.name(), peak.height)
            error = info.error
        except Exception as exception:
            error = exception

        if error is not None:
            return expected == "accept", False, str(error)

        # It also has to make it into a block, which is when its vault spend is moved.
        result = mempool.create_bundle_from_mempool(peak.header_hash)
        if result is None or not result[0].coin_spends:
            return expected == "accept", False, "left out of the block"

        in_block = {spend.coin.name() for spend in result[0].coin_spends}
        original = {spend.coin.name() for spend in bundle.coin_spends}
        return expected == "accept", True, "moved" if in_block != original else "as is"


async def main() -> None:
    logging.disable(logging.WARNING)
    paths = sorted(Path(os.environ["SAGE_VAULT_RECORDS"]).glob("*.txt"))
    failed = 0
    outcomes: dict[str, int] = defaultdict(int)

    for path in paths:
        with tempfile.TemporaryDirectory() as folder:
            expected, accepted, outcome = await submit(path, folder)

        label = f"{'accepted' if accepted else 'rejected'}: {outcome}"
        outcomes[label] += 1

        if accepted != expected:
            failed += 1
            print(f"WRONG {path.stem}: {label}")

    for label, count in sorted(outcomes.items()):
        print(f"{count:5} {label}")

    print(f"{len(paths) - failed} of {len(paths)} as expected")
    sys.exit(failed != 0 or not paths)


asyncio.run(main())
