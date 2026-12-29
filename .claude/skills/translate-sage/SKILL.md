---
name: translate-sage
description: Refresh, translate and verify every shipped Sage Lingui catalog before a release or on an explicit translation request. Leave catalogs alone during ordinary feature and fix work.
---

# Translate Sage

Work at the repository root on the final release candidate, before building or tagging. Follow the concurrent build rules in `AGENTS.md`. Start with `pnpm install --frozen-lockfile --prefer-offline`. Check `lingui.config.js` against `src/contexts/LanguageContext.tsx` and `src/i18n.ts`. Include every shipped locale. Update the checker if catalog paths or supported locales change.

1. Record the baseline with `node .claude/skills/translate-sage/scripts/check.mjs`. Inspect any fuzzy flags **before** extraction, which can discard flags. Keep a copy of uncommitted translations. Run `python3 scripts/agent-run.py pnpm extract --clean --overwrite` to remove obsolete messages and refresh en-US, including changed text behind explicit IDs.
2. Compare the old and new English messages by ID. Read the referenced source for changed meanings, placeholders and potentially ambiguous labels. Translate all missing, fuzzy, stale and inappropriate English copies in each target PO. For explicit IDs such as `sending_to_recipients`, translate the English **msgstr**. Preserve valid translations, comments, protocol names, units, whitespace, numbered tags and the argument names, selectors and counts in each ICU branch.
3. Review the meaning in context. Use formal **Sie** in German, **tú** in Mexican Spanish and concise Simplified Chinese. Use the adjacent translations and these distinctions.

| Meaning                      | de-DE                                | es-MX                                   | zh-CN              |
| ---------------------------- | ------------------------------------ | --------------------------------------- | ------------------ |
| Offer                        | Angebot                              | oferta                                  | 报价               |
| Network fee                  | Netzwerkgebühr                       | comisión de red                         | 网络手续费         |
| Change address               | Wechselgeldadresse                   | dirección de cambio                     | 找零地址           |
| Recovery phrase              | Wiederherstellungsphrase             | frase de recuperación                   | 助记词             |
| Private key                  | Privater Schlüssel                   | clave privada                           | 私钥               |
| Claw back / claim / finalize | zurückholen / einlösen / abschließen | recuperar / reclamar / finalizar        | 撤回 / 领取 / 完成 |
| Underlying / strike price    | Basiswert / Ausübungspreis           | activo subyacente / precio de ejercicio | 标的资产 / 行权价  |

Verify who pays and receives, per-offer versus per-fill fees, on-chain cancellation versus local deletion, irreversible burns, backups, and exactly what a signature or site permission allows. Clawback returns funds to the sender. Claiming v1 pays the claimant and ends the sender's right to recall. Finalizing pays the original recipient.

4. Run the checker again. Review every new source-identical value before adding a legitimate exception to the appropriate locale. Fix all errors. Re-run extraction with the same flags and verify no further changes. Check against source without relying on runtime fallbacks.

```sh
python3 scripts/agent-run.py pnpm exec lingui check sync --clean --overwrite
python3 scripts/agent-run.py pnpm exec lingui check missing --mode catalog
python3 scripts/agent-run.py node .claude/skills/translate-sage/scripts/check.mjs
python3 scripts/agent-run.py node --test .claude/skills/translate-sage/scripts/check.test.mjs
```

The checker compiles in memory. Verify the rendered UI with disposable sandbox wallets across locales, including a formatted amount, a warning, a multi-recipient summary and singular and plural counts. Check for clipping and untranslated fragments. Report counts, exceptions and unresolved issues. Include the PO changes in release preparation. Hold the release if checks fail or wording affecting funds is uncertain. Repeat after any further string changes. This skill does not tag or publish.
