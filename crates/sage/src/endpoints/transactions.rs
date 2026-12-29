use std::time::Duration;

use chia_wallet_sdk::{
    chia::puzzle_types::nft::NftMetadata,
    driver::{MetadataUpdate, UriKind},
    prelude::*,
};
use itertools::Itertools;
use sage_api::{
    AddNftUri, AssignNftsToDid, AutoCombineCat, AutoCombineCatResponse, AutoCombineXch,
    AutoCombineXchResponse, BulkMintNfts, BulkMintNftsResponse, BulkSendCat, BulkSendXch,
    CancelOptions, ClaimClawback, Combine, CreateDid, ExerciseOptions, FinalizeClawback, IssueCat,
    MintOption, MintOptionResponse, MultiSend, NftUriKind, NormalizeDids, OptionAsset, SendCat,
    SendXch, SignCoinSpends, SignCoinSpendsResponse, Split, SubmitTransaction,
    SubmitTransactionResponse, TransactionResponse, TransferDids, TransferNfts, TransferOptions,
    ViewCoinSpends, ViewCoinSpendsResponse,
};
use sage_assets::fetch_uris_without_hash;
use sage_database::{Asset, AssetKind};
use sage_wallet::{
    MultiSendPayment, OPTION_AMOUNT, SpendGuard, WalletKind, WalletNftMint, WalletOptionMint,
    vault_transaction_hash,
};
use tokio::time::timeout;

use crate::{
    CheckedHandleSends, ConfirmationInfo, Error, ResolvedRecipients, Result, Sage,
    amount_after_fee, build_with_fee, json_bundle, json_spend, parse_amount, parse_coin_ids,
    parse_did_id, parse_hash, parse_memos, parse_nft_id, parse_option_id, parse_signature,
    parse_token_id, pending_key, rust_bundle, rust_spend, selectable_coin_ids,
};

impl Sage {
    pub async fn send_xch(&self, req: SendXch) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let mut info = ConfirmationInfo::default();
        let puzzle_hash = self
            .resolve_recipient(&req.address, &req.confirmed_handles, &mut info)
            .await?;
        let amount = parse_amount(req.amount)?;
        let fee = parse_amount(req.fee)?;
        let memos = parse_memos(req.memos)?;
        let selected_coin_ids = selectable_coin_ids(&wallet, req.coin_ids, None).await?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| {
            let amount = if req.deduct_fee {
                amount_after_fee(amount, fee)?
            } else {
                amount
            };

            wallet
                .send_xch_with_coins(
                    vec![(puzzle_hash, amount)],
                    fee,
                    memos.clone(),
                    req.clawback,
                    selected_coin_ids.clone(),
                )
                .await?
        });
        self.transact_with(coin_spends, req.auto_submit, info, &spends)
            .await
    }

    pub async fn bulk_send_xch(&self, req: BulkSendXch) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;

        let amount = parse_amount(req.amount)?;

        let mut info = ConfirmationInfo::default();
        let addresses = req.addresses.iter().map(String::as_str).collect_vec();
        let amounts: Vec<(Bytes32, u64)> = self
            .resolve_recipients(&addresses, &req.confirmed_handles, &mut info)
            .await?
            .into_iter()
            .map(|puzzle_hash| (puzzle_hash, amount))
            .collect();

        let fee = parse_amount(req.fee)?;
        let memos = parse_memos(req.memos)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .send_xch(amounts.clone(), fee, memos.clone(), None)
            .await?);
        self.transact_with(coin_spends, req.auto_submit, info, &spends)
            .await
    }

    pub async fn combine(&self, req: Combine) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let fee = parse_amount(req.fee)?;
        let coin_ids = parse_coin_ids(req.coin_ids)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .combine(coin_ids.clone(), fee)
            .await?);
        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn auto_combine_xch(&self, req: AutoCombineXch) -> Result<AutoCombineXchResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let fee = parse_amount(req.fee)?;
        let max_amount = req.max_coin_amount.map(parse_amount).transpose()?;

        let coins = wallet
            .db
            .selectable_xch_coins()
            .await?
            .into_iter()
            .filter(|coin| {
                let Some(max_amount) = max_amount else {
                    return true;
                };
                coin.amount <= max_amount
            })
            .sorted_by_key(|coin| coin.amount)
            .take(req.max_coins as usize)
            .collect_vec();

        let coin_ids = coins
            .iter()
            .map(|coin| hex::encode(coin.coin_id()))
            .collect_vec();

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .combine(coins.iter().map(Coin::coin_id).collect(), fee)
            .await?);
        let response = self.transact(coin_spends, req.auto_submit, &spends).await?;

        Ok(AutoCombineXchResponse {
            coin_ids,
            summary: response.summary,
            coin_spends: response.coin_spends,
        })
    }

    pub async fn split(&self, req: Split) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let fee = parse_amount(req.fee)?;
        let coin_ids = parse_coin_ids(req.coin_ids)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .split(coin_ids.clone(), req.output_count as usize, fee)
            .await?);
        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn auto_combine_cat(&self, req: AutoCombineCat) -> Result<AutoCombineCatResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let fee = parse_amount(req.fee)?;
        let asset_id = parse_token_id(&wallet, req.asset_id).await?;
        let max_amount = req.max_coin_amount.map(parse_amount).transpose()?;

        let cats = wallet
            .db
            .selectable_cat_coins(asset_id)
            .await?
            .into_iter()
            .filter(|cat| {
                let Some(max_amount) = max_amount else {
                    return true;
                };
                cat.coin.amount <= max_amount
            })
            .sorted_by_key(|cat| cat.coin.amount)
            .take(req.max_coins as usize)
            .collect_vec();

        let coin_ids = cats
            .iter()
            .map(|cat| hex::encode(cat.coin.coin_id()))
            .collect_vec();

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .combine(cats.iter().map(|row| row.coin.coin_id()).collect(), fee)
            .await?);
        let response = self.transact(coin_spends, req.auto_submit, &spends).await?;

        Ok(AutoCombineCatResponse {
            coin_ids,
            summary: response.summary,
            coin_spends: response.coin_spends,
        })
    }

    pub async fn issue_cat(&self, req: IssueCat) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let amount = parse_amount(req.amount)?;
        let fee = parse_amount(req.fee)?;
        let hidden_puzzle_hash = if req.revocable {
            Some(wallet.change_p2_puzzle_hash().await?)
        } else {
            None
        };

        // The asset id comes from the coin that's spent to issue it, so it's taken from the
        // transaction that's priced.
        let (coin_spends, asset_id) = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .issue_cat_with_hidden_puzzle_hash(amount, fee, None, hidden_puzzle_hash)
            .await?);
        let mut tx = wallet.db.tx().await?;

        tx.insert_asset(Asset {
            hash: asset_id,
            name: Some(req.name),
            ticker: Some(req.ticker),
            precision: 3,
            icon_url: None,
            description: None,
            is_sensitive_content: false,
            is_visible: true,
            hidden_puzzle_hash,
            kind: AssetKind::Token,
        })
        .await?;
        tx.commit().await?;

        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn send_cat(&self, req: SendCat) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let asset_id = parse_token_id(&wallet, req.asset_id).await?;
        let mut info = ConfirmationInfo::default();
        let puzzle_hash = self
            .resolve_recipient(&req.address, &req.confirmed_handles, &mut info)
            .await?;
        let amount = parse_amount(req.amount)?;
        let fee = parse_amount(req.fee)?;
        let memos = parse_memos(req.memos)?;
        let selected_coin_ids = selectable_coin_ids(&wallet, req.coin_ids, Some(asset_id)).await?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .send_cat_with_coins(
                asset_id,
                vec![(puzzle_hash, amount)],
                fee,
                req.include_hint,
                memos.clone(),
                req.clawback,
                selected_coin_ids.clone(),
            )
            .await?);
        self.transact_with(coin_spends, req.auto_submit, info, &spends)
            .await
    }

    pub async fn bulk_send_cat(&self, req: BulkSendCat) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let asset_id = parse_token_id(&wallet, req.asset_id).await?;

        let amount = parse_amount(req.amount)?;

        let mut info = ConfirmationInfo::default();
        let addresses = req.addresses.iter().map(String::as_str).collect_vec();
        let amounts: Vec<(Bytes32, u64)> = self
            .resolve_recipients(&addresses, &req.confirmed_handles, &mut info)
            .await?
            .into_iter()
            .map(|puzzle_hash| (puzzle_hash, amount))
            .collect();

        let fee = parse_amount(req.fee)?;
        let memos = parse_memos(req.memos)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .send_cat(
                asset_id,
                amounts.clone(),
                fee,
                req.include_hint,
                memos.clone(),
                None,
            )
            .await?);
        self.transact_with(coin_spends, req.auto_submit, info, &spends)
            .await
    }

    pub async fn multi_send(&self, req: MultiSend) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;

        let mut info = ConfirmationInfo::default();
        let addresses = req
            .payments
            .iter()
            .map(|payment| payment.address.as_str())
            .collect_vec();
        let puzzle_hashes = self
            .resolve_recipients(&addresses, &req.confirmed_handles, &mut info)
            .await?;

        let mut payments = Vec::with_capacity(req.payments.len());

        for (payment, puzzle_hash) in req.payments.into_iter().zip(puzzle_hashes) {
            let asset_id = if let Some(asset_id) = payment.asset_id {
                Some(parse_token_id(&wallet, asset_id).await?)
            } else {
                None
            };
            let amount = parse_amount(payment.amount)?;
            let memos = parse_memos(payment.memos)?;

            payments.push(MultiSendPayment {
                asset_id,
                amount,
                puzzle_hash,
                memos,
            });
        }

        let fee = parse_amount(req.fee)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .multi_send(payments.clone(), fee)
            .await?);
        self.transact_with(coin_spends, req.auto_submit, info, &spends)
            .await
    }

    pub async fn create_did(&self, req: CreateDid) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let fee = parse_amount(req.fee)?;

        let (coin_spends, did) = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .create_did(fee)
            .await?);

        wallet
            .db
            .insert_asset(Asset {
                name: Some(req.name.clone()),
                ticker: None,
                precision: 1,
                hash: did.info.launcher_id,
                icon_url: None,
                description: None,
                is_sensitive_content: false,
                is_visible: true,
                hidden_puzzle_hash: None,
                kind: AssetKind::Did,
            })
            .await?;

        self.transact_with(
            coin_spends,
            req.auto_submit,
            ConfirmationInfo::default(),
            &spends,
        )
        .await
    }

    pub async fn bulk_mint_nfts(&self, req: BulkMintNfts) -> Result<BulkMintNftsResponse> {
        let wallet = self.wallet()?;
        let _mint = self.mint_lock.lock().await;
        let fee = parse_amount(req.fee)?;
        let did_id = parse_did_id(req.did_id)?;

        let mut mints = Vec::with_capacity(req.mints.len());
        let mut info = ConfirmationInfo::default();

        let addresses = req
            .mints
            .iter()
            .flat_map(|item| [item.address.as_deref(), item.royalty_address.as_deref()])
            .flatten()
            .collect_vec();
        let recipients = self
            .resolve_recipient_map(&addresses, &req.confirmed_handles, &mut info)
            .await?;

        for item in req.mints {
            mints.push(self.convert_nft_mint(item, &recipients, &mut info).await?);
        }

        // Once we start selecting coins, keep the lock through fee retries
        // and submission. File downloads can run alongside other spends.
        let spends = wallet.lock_spends().await;
        let (coin_spends, nfts) = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .bulk_mint_nfts(fee, did_id, mints.clone())
            .await?);

        let mut nft_ids = Vec::with_capacity(nfts.len());

        for nft in nfts {
            nft_ids.push(Address::new(nft.info.launcher_id, "nft".to_string()).encode()?);
        }

        if req.auto_submit {
            info.handles = self
                .recheck_mint_recipients(&info.handle_sends, &req.confirmed_handles)
                .await?;
            self.submit_created(&coin_spends, &mut info, &spends)
                .await?;
        }
        // The summary can still download previews for caller-supplied hashes.
        drop(spends);
        let draft = std::mem::take(&mut info.handle_sends);
        let key = (!req.auto_submit).then(|| pending_key(&coin_spends));
        let vault_draft = (!req.auto_submit && matches!(wallet.kind, WalletKind::Vault { .. }))
            .then(|| vault_transaction_hash(&coin_spends));
        let mut response = self.transaction_response(coin_spends, info).await?;

        if let Some(key) = key {
            // Another payment may have updated the last address sent to
            // during the preview. Check and register the draft only now.
            let _spends = wallet.lock_spends().await;
            if !draft.is_empty() {
                response.summary.handles = self
                    .recheck_mint_recipients(&draft, &req.confirmed_handles)
                    .await?;
            }
            // An address-only draft can share spends with an earlier handle draft.
            self.remember_handle_sends(key, &draft).await?;
        }

        if let Some(draft) = vault_draft {
            self.remember_vault_spends(draft);
        }

        Ok(BulkMintNftsResponse {
            nft_ids,
            summary: response.summary,
            coin_spends: response.coin_spends,
        })
    }

    pub async fn transfer_nfts(&self, req: TransferNfts) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let nft_ids = req
            .nft_ids
            .into_iter()
            .map(parse_nft_id)
            .collect::<Result<Vec<_>>>()?;
        let mut info = ConfirmationInfo::default();
        let puzzle_hash = self
            .resolve_recipient(&req.address, &req.confirmed_handles, &mut info)
            .await?;
        let fee = parse_amount(req.fee)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .transfer_nfts(nft_ids.clone(), puzzle_hash, fee, req.clawback)
            .await?);
        self.transact_with(coin_spends, req.auto_submit, info, &spends)
            .await
    }

    pub async fn add_nft_uri(&self, req: AddNftUri) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let nft_id = parse_nft_id(req.nft_id)?;
        let fee = parse_amount(req.fee)?;

        let uri = match req.kind {
            NftUriKind::Data => MetadataUpdate {
                kind: UriKind::Data,
                uri: req.uri,
            },
            NftUriKind::Metadata => MetadataUpdate {
                kind: UriKind::Metadata,
                uri: req.uri,
            },
            NftUriKind::License => MetadataUpdate {
                kind: UriKind::License,
                uri: req.uri,
            },
        };

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .add_nft_uri(nft_id, fee, uri.clone())
            .await?);
        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn assign_nfts_to_did(&self, req: AssignNftsToDid) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let nft_ids = req
            .nft_ids
            .into_iter()
            .map(parse_nft_id)
            .collect::<Result<Vec<_>>>()?;
        let did_id = req.did_id.map(parse_did_id).transpose()?;
        let fee = parse_amount(req.fee)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .assign_nfts(nft_ids.clone(), did_id, fee)
            .await?);
        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn transfer_dids(&self, req: TransferDids) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let did_ids = req
            .did_ids
            .into_iter()
            .map(parse_did_id)
            .collect::<Result<Vec<_>>>()?;
        let mut info = ConfirmationInfo::default();
        let puzzle_hash = self
            .resolve_recipient(&req.address, &req.confirmed_handles, &mut info)
            .await?;
        let fee = parse_amount(req.fee)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .transfer_dids(did_ids.clone(), puzzle_hash, fee, req.clawback)
            .await?);
        self.transact_with(coin_spends, req.auto_submit, info, &spends)
            .await
    }

    pub async fn normalize_dids(&self, req: NormalizeDids) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let did_ids = req
            .did_ids
            .into_iter()
            .map(parse_did_id)
            .collect::<Result<Vec<_>>>()?;
        let fee = parse_amount(req.fee)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .normalize_dids(did_ids.clone(), fee)
            .await?);
        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn mint_option(&self, req: MintOption) -> Result<MintOptionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let fee = parse_amount(req.fee)?;

        let underlying_type = self.parse_option_asset(req.underlying).await?;
        let strike_type = self.parse_option_asset(req.strike).await?;

        // The fee can only come out of the underlying amount if it's paid in the same asset.
        if req.deduct_fee && !matches!(underlying_type, OptionType::Xch { .. }) {
            return Err(Error::InvalidAmount(
                "the fee can only be deducted from an XCH underlying amount".to_string(),
            ));
        }

        let (coin_spends, option) = build_with_fee!(self, fee, req.fee_per_cost, |fee| {
            // The option's own singleton comes out of the amount too, so that the whole amount
            // is what minting spends.
            let underlying_type = match underlying_type {
                OptionType::Xch { amount } if req.deduct_fee => OptionType::Xch {
                    amount: amount_after_fee(amount, fee.saturating_add(OPTION_AMOUNT))?,
                },
                underlying_type => underlying_type,
            };

            wallet
                .mint_option(
                    WalletOptionMint {
                        expiration_seconds: req.expiration_seconds,
                        underlying_type,
                        strike_type,
                    },
                    fee,
                )
                .await?
        });

        let response = self.transact(coin_spends, req.auto_submit, &spends).await?;

        Ok(MintOptionResponse {
            option_id: Address::new(option.info.launcher_id, "option".to_string()).encode()?,
            summary: response.summary,
            coin_spends: response.coin_spends,
        })
    }

    async fn parse_option_asset(&self, asset: OptionAsset) -> Result<OptionType> {
        let amount = asset
            .amount
            .to_u64()
            .ok_or(Error::InvalidCoinAmount(asset.amount.to_string()))?;

        let Some(asset_id) = asset.asset_id else {
            return Ok(OptionType::Xch { amount });
        };

        let wallet = self.wallet()?;

        let asset_id = parse_token_id(&wallet, asset_id).await?;

        self.cache_cat(asset_id, None).await?;

        let hidden_puzzle_hash = wallet
            .db
            .existing_hidden_puzzle_hash(asset_id)
            .await?
            .unwrap_or_default();

        Ok(if let Some(hidden_puzzle_hash) = hidden_puzzle_hash {
            OptionType::RevocableCat {
                asset_id,
                hidden_puzzle_hash,
                amount,
            }
        } else {
            OptionType::Cat { asset_id, amount }
        })
    }

    pub async fn transfer_options(&self, req: TransferOptions) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let option_ids = req
            .option_ids
            .into_iter()
            .map(parse_option_id)
            .collect::<Result<Vec<_>>>()?;
        let mut info = ConfirmationInfo::default();
        let puzzle_hash = self
            .resolve_recipient(&req.address, &req.confirmed_handles, &mut info)
            .await?;
        let fee = parse_amount(req.fee)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .transfer_options(option_ids.clone(), puzzle_hash, fee, req.clawback)
            .await?);
        self.transact_with(coin_spends, req.auto_submit, info, &spends)
            .await
    }

    pub async fn exercise_options(&self, req: ExerciseOptions) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let option_ids = req
            .option_ids
            .into_iter()
            .map(parse_option_id)
            .collect::<Result<Vec<_>>>()?;
        let fee = parse_amount(req.fee)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .exercise_options(option_ids.clone(), fee)
            .await?);
        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn cancel_options(&self, req: CancelOptions) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let option_ids = req
            .option_ids
            .into_iter()
            .map(parse_option_id)
            .collect::<Result<Vec<_>>>()?;
        let fee = parse_amount(req.fee)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .cancel_options(option_ids.clone(), fee)
            .await?);
        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn finalize_clawback(&self, req: FinalizeClawback) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let coin_ids = parse_coin_ids(req.coin_ids)?;
        let fee = parse_amount(req.fee)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .finalize_clawback(coin_ids.clone(), fee)
            .await?);
        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn claim_clawback(&self, req: ClaimClawback) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let coin_ids = parse_coin_ids(req.coin_ids)?;
        let fee = parse_amount(req.fee)?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .claim_clawback(coin_ids.clone(), fee)
            .await?);
        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn sign_coin_spends(&self, req: SignCoinSpends) -> Result<SignCoinSpendsResponse> {
        let coin_spends = req
            .coin_spends
            .into_iter()
            .map(rust_spend)
            .collect::<Result<Vec<_>>>()?;
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let origin = self.spend_origin(&coin_spends);
        let mut spend_bundle = self.sign_from(coin_spends, req.partial, origin).await?;
        let is_signed = spend_bundle.aggregated_signature != Signature::default();

        if let Some(signature) = req.aggregated_signature {
            let existing = parse_signature(signature)?;
            let signature = spend_bundle.aggregated_signature;

            spend_bundle.aggregated_signature = if signature == Signature::default()
                || existing == signature
                || self.is_fully_signed(&spend_bundle.coin_spends, &existing)?
            {
                existing
            } else {
                existing + &signature
            };
        }

        let json_bundle = json_bundle(&spend_bundle);

        // Whoever gets the signature can submit it, now or later.
        if is_signed && (req.partial || !req.auto_submit) {
            wallet.hold_signed_transaction(&spend_bundle).await?;
        }

        if req.auto_submit {
            self.submit(spend_bundle, is_signed, &spends).await?;
        }

        Ok(SignCoinSpendsResponse {
            spend_bundle: json_bundle,
        })
    }

    pub async fn view_coin_spends(&self, req: ViewCoinSpends) -> Result<ViewCoinSpendsResponse> {
        let coin_spends = req
            .coin_spends
            .into_iter()
            .map(rust_spend)
            .collect::<Result<Vec<_>>>()?;

        if req.for_signing {
            let wallet = self.wallet()?;

            if matches!(wallet.kind, WalletKind::Vault { .. }) {
                let origin = self.spend_origin(&coin_spends);
                self.check_vault_transaction(&wallet, coin_spends.clone(), origin, &[])
                    .await?;
            }
        }

        Ok(ViewCoinSpendsResponse {
            summary: self.summarize_request(coin_spends).await?,
        })
    }

    pub async fn submit_transaction(
        &self,
        req: SubmitTransaction,
    ) -> Result<SubmitTransactionResponse> {
        let spend_bundle = rust_bundle(req.spend_bundle)?;
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        self.submit(spend_bundle, false, &spends).await?;

        Ok(SubmitTransactionResponse {})
    }

    pub(crate) async fn transact(
        &self,
        coin_spends: Vec<CoinSpend>,
        auto_submit: bool,
        spends: &SpendGuard<'_>,
    ) -> Result<TransactionResponse> {
        self.transact_with(
            coin_spends,
            auto_submit,
            ConfirmationInfo::default(),
            spends,
        )
        .await
    }

    pub(crate) async fn transact_with(
        &self,
        coin_spends: Vec<CoinSpend>,
        auto_submit: bool,
        mut info: ConfirmationInfo,
        spends: &SpendGuard<'_>,
    ) -> Result<TransactionResponse> {
        if auto_submit {
            self.submit_created(&coin_spends, &mut info, spends).await?;
            return self.transaction_response(coin_spends, info).await;
        }
        let key = pending_key(&coin_spends);
        let vault_draft = matches!(self.wallet()?.kind, WalletKind::Vault { .. })
            .then(|| vault_transaction_hash(&coin_spends));
        let draft = std::mem::take(&mut info.handle_sends);
        let response = self.transaction_response(coin_spends, info).await?;
        self.remember_handle_sends(key, &draft).await?;
        if let Some(hash) = vault_draft {
            self.remember_vault_spends(hash);
        }
        Ok(response)
    }

    async fn submit_created(
        &self,
        coin_spends: &[CoinSpend],
        info: &mut ConfirmationInfo,
        spends: &SpendGuard<'_>,
    ) -> Result<()> {
        // The handles were verified while the transaction was created.
        let spend_bundle = self.sign(coin_spends.to_vec(), false).await?;
        let checked = CheckedHandleSends {
            key: pending_key(coin_spends),
            to_record: std::mem::take(&mut info.handle_sends),
        };
        self.submit_rechecked(spend_bundle, true, spends, Some(checked))
            .await
    }

    async fn transaction_response(
        &self,
        coin_spends: Vec<CoinSpend>,
        info: ConfirmationInfo,
    ) -> Result<TransactionResponse> {
        let json_spends = coin_spends.iter().map(json_spend).collect();
        let summary = self.summarize(coin_spends, info).await?;
        Ok(TransactionResponse {
            summary,
            coin_spends: json_spends,
        })
    }

    pub(crate) async fn convert_nft_mint(
        &self,
        item: sage_api::NftMint,
        recipients: &ResolvedRecipients,
        info: &mut ConfirmationInfo,
    ) -> Result<WalletNftMint> {
        let testnet = self.network().genesis_challenge == TESTNET11_CONSTANTS.genesis_challenge;

        let royalty_puzzle_hash = item
            .royalty_address
            .map(|address| recipients.get(&address))
            .transpose()?;

        let royalty_ten_thousandths = item.royalty_ten_thousandths;

        let data_hash = if let Some(data_hash) = item.data_hash {
            Some(parse_hash(data_hash)?)
        } else if item.data_uris.is_empty() {
            None
        } else {
            Some(fetch_uri_hash(info, item.data_uris.clone(), testnet).await?)
        };

        let metadata_hash = if let Some(metadata_hash) = item.metadata_hash {
            Some(parse_hash(metadata_hash)?)
        } else if item.metadata_uris.is_empty() {
            None
        } else {
            Some(fetch_uri_hash(info, item.metadata_uris.clone(), testnet).await?)
        };

        let license_hash = if let Some(license_hash) = item.license_hash {
            Some(parse_hash(license_hash)?)
        } else if item.license_uris.is_empty() {
            None
        } else {
            Some(fetch_uri_hash(info, item.license_uris.clone(), testnet).await?)
        };

        let p2_puzzle_hash = item
            .address
            .map(|address| recipients.get(&address))
            .transpose()?;

        Ok(WalletNftMint {
            metadata: NftMetadata {
                edition_number: item.edition_number.unwrap_or(1) as u64,
                edition_total: item.edition_total.unwrap_or(1) as u64,
                data_uris: item.data_uris,
                data_hash,
                metadata_uris: item.metadata_uris,
                metadata_hash,
                license_uris: item.license_uris,
                license_hash,
            },
            p2_puzzle_hash,
            royalty_puzzle_hash,
            royalty_basis_points: royalty_ten_thousandths,
        })
    }
}

async fn fetch_uri_hash(
    info: &mut ConfirmationInfo,
    uris: Vec<String>,
    testnet: bool,
) -> Result<Bytes32> {
    if let Some(&hash) = info.uri_hashes.get(&uris) {
        return Ok(hash);
    }

    let data = timeout(
        Duration::from_secs(10),
        fetch_uris_without_hash(uris.clone(), testnet),
    )
    .await??;

    let hash = data.hash;
    info.uri_hashes.insert(uris, hash);
    info.nft_data.insert(hash, data);

    Ok(hash)
}
