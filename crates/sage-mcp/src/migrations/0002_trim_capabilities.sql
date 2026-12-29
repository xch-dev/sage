-- Agents could only be granted these until now, so any other stored key was ignored. Drop those, or
-- making more of them grantable would hand them to agents without the user knowing.
UPDATE sage_agents SET capabilities_json = (
    SELECT json_group_array(value) FROM json_each(capabilities_json) WHERE value IN (
        'wallet.get_wallet',
        'wallet.get_sync_status',
        'wallet.get_version',
        'wallet.get_tokens',
        'wallet.get_coins',
        'wallet.get_coins_by_ids',
        'wallet.get_spendable_coin_count',
        'wallet.get_transactions',
        'wallet.get_transaction',
        'wallet.get_pending_transactions',
        'wallet.get_xch_usd_price',
        'wallet.check_address'
    )
);
