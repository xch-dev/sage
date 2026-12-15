use tauri::{AppHandle, State};

use super::super::runtime::{start_test_app, stop_test_apps, unique_run_id};
use super::super::store::SandboxAppResult;
use super::super::types::{SandboxPersistenceReadProbeResult, SandboxPersistenceWriteProbeResult};
use super::poll::{poll_persistence_read, poll_persistence_write};
use crate::{AppsHostState, BUILTIN_PERSISTENCE_INCOGNITO_ID, BUILTIN_PERSISTENCE_PERSISTENT_ID};

pub(in crate::sandbox) async fn run_persistence_test(
    app: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
) -> Result<((bool, Option<String>), (bool, Option<String>)), String> {
    let run_id = unique_run_id("sandbox-persistence");
    let app_ids = [
        BUILTIN_PERSISTENCE_PERSISTENT_ID,
        BUILTIN_PERSISTENCE_INCOGNITO_ID,
    ];

    stop_test_apps(app, apps_state, &app_ids).await?;

    let write_probe_result = async {
        start_test_app(
            app,
            apps_state,
            BUILTIN_PERSISTENCE_PERSISTENT_ID,
            &[("runId", run_id.clone()), ("phase", "write".into())],
        )
        .await?;
        start_test_app(
            app,
            apps_state,
            BUILTIN_PERSISTENCE_INCOGNITO_ID,
            &[("runId", run_id.clone()), ("phase", "write".into())],
        )
        .await?;

        poll_persistence_write(apps_state, &run_id, 2, super::PROBE_TIMEOUT_MS).await
    }
    .await;

    let stop_result = stop_test_apps(app, apps_state, &app_ids).await;
    let write_results = write_probe_result?;
    stop_result?;

    if let Some(failed) = persistence_write_verdict(&write_results)? {
        return Ok(failed);
    }

    let read_probe_result = async {
        start_test_app(
            app,
            apps_state,
            BUILTIN_PERSISTENCE_PERSISTENT_ID,
            &[("runId", run_id.clone()), ("phase", "read".into())],
        )
        .await?;
        start_test_app(
            app,
            apps_state,
            BUILTIN_PERSISTENCE_INCOGNITO_ID,
            &[("runId", run_id.clone()), ("phase", "read".into())],
        )
        .await?;

        poll_persistence_read(apps_state, &run_id, 2, super::PROBE_TIMEOUT_MS).await
    }
    .await;

    let stop_result = stop_test_apps(app, apps_state, &app_ids).await;
    let read_results = read_probe_result?;
    stop_result?;

    persistence_read_verdict(&read_results)
}

type ProbeVerdict = (bool, Option<String>);

/// Checks the write phase's reports. `Ok(Some(..))` is a final failure for both capabilities, and
/// `Ok(None)` means the read phase should run. A missing report or a probe app that reported an
/// error says nothing about the sandbox: the probe could not finish (`Err`), so the runner may try
/// again.
fn persistence_write_verdict(
    results: &[SandboxAppResult<SandboxPersistenceWriteProbeResult>],
) -> Result<Option<(ProbeVerdict, ProbeVerdict)>, String> {
    for (label, app_id) in [
        ("Persistent", BUILTIN_PERSISTENCE_PERSISTENT_ID),
        ("Incognito", BUILTIN_PERSISTENCE_INCOGNITO_ID),
    ] {
        let Some(result) = results.iter().find(|r| r.app_id == app_id) else {
            return Err(format!("{label} write result is missing."));
        };

        if let Some(error) = &result.data.error {
            return Err(format!("{label} write probe reported error: {error}"));
        }

        if !result.data.local_storage_wrote || !result.data.indexed_db_wrote {
            let message = format!("{label} write probe failed.");
            return Ok(Some((
                (false, Some(message.clone())),
                (false, Some(message)),
            )));
        }
    }

    Ok(None)
}

/// The persistence capabilities' verdicts from the read phase's reports, as
/// `(normal, incognito)`.
///
/// Incognito storage surviving a reopen is what this probe exists to catch, so it is checked
/// first and is a final verdict. Otherwise a missing report or a probe app that reported an error
/// means the probe could not finish (`Err`), so the runner may try again.
fn persistence_read_verdict(
    results: &[SandboxAppResult<SandboxPersistenceReadProbeResult>],
) -> Result<(ProbeVerdict, ProbeVerdict), String> {
    let persistent = results
        .iter()
        .find(|r| r.app_id == BUILTIN_PERSISTENCE_PERSISTENT_ID);
    let incognito = results
        .iter()
        .find(|r| r.app_id == BUILTIN_PERSISTENCE_INCOGNITO_ID);

    let incognito_retained =
        incognito.is_some_and(|r| r.data.local_storage_present || r.data.indexed_db_present);

    if !incognito_retained {
        for (label, result) in [("persistent", persistent), ("incognito", incognito)] {
            let Some(result) = result else {
                return Err(format!("Missing {label} read result."));
            };

            if let Some(error) = &result.data.error {
                return Err(format!("{label} read probe reported error: {error}"));
            }
        }
    }

    let normal = match persistent {
        Some(read)
            if read.data.error.is_none()
                && read.data.local_storage_present
                && read.data.indexed_db_present =>
        {
            (
                true,
                Some("Persistent mode retained localStorage and IndexedDB across reopen.".into()),
            )
        }
        Some(read) => (
            false,
            Some(
                read.data
                    .error
                    .clone()
                    .unwrap_or_else(|| "Persistent read probe mismatch.".into()),
            ),
        ),
        None => (false, Some("Missing persistent read result.".into())),
    };

    let incognito = match incognito {
        Some(read) if read.data.error.is_none() && !incognito_retained => (
            true,
            Some("Incognito mode did not retain localStorage or IndexedDB across reopen.".into()),
        ),
        Some(read) => (
            false,
            Some(format!(
                "Incognito read probe mismatch: localStorage present={}, IndexedDB present={}.",
                read.data.local_storage_present, read.data.indexed_db_present,
            )),
        ),
        None => (false, Some("Missing incognito read result.".into())),
    };

    Ok((normal, incognito))
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = BUILTIN_PERSISTENCE_PERSISTENT_ID;
    const I: &str = BUILTIN_PERSISTENCE_INCOGNITO_ID;

    fn write(
        app_id: &str,
        wrote: bool,
        error: Option<&str>,
    ) -> SandboxAppResult<SandboxPersistenceWriteProbeResult> {
        SandboxAppResult {
            app_id: app_id.into(),
            data: SandboxPersistenceWriteProbeResult {
                run_id: "r".into(),
                local_storage_wrote: wrote,
                indexed_db_wrote: wrote,
                error: error.map(str::to_string),
            },
        }
    }

    fn read(
        app_id: &str,
        present: bool,
        error: Option<&str>,
    ) -> SandboxAppResult<SandboxPersistenceReadProbeResult> {
        SandboxAppResult {
            app_id: app_id.into(),
            data: SandboxPersistenceReadProbeResult {
                run_id: "r".into(),
                local_storage_present: present,
                indexed_db_present: present,
                error: error.map(str::to_string),
            },
        }
    }

    #[test]
    fn clean_write_phase_moves_on_to_the_read_phase() {
        let got = persistence_write_verdict(&[write(P, true, None), write(I, true, None)]);
        assert!(matches!(got, Ok(None)), "{got:?}");
    }

    #[test]
    fn write_error_or_missing_report_is_unfinished() {
        assert!(
            persistence_write_verdict(&[write(P, true, None), write(I, false, Some("boom"))])
                .is_err()
        );
        assert!(persistence_write_verdict(&[write(P, true, None)]).is_err());
    }

    #[test]
    fn failed_write_without_an_error_is_final() {
        let got = persistence_write_verdict(&[write(P, false, None), write(I, true, None)]);
        assert!(matches!(got, Ok(Some(((false, _), (false, _))))), "{got:?}");
    }

    #[test]
    fn expected_reads_pass_both() {
        let got = persistence_read_verdict(&[read(P, true, None), read(I, false, None)]);
        assert!(matches!(got, Ok(((true, _), (true, _)))), "{got:?}");
    }

    #[test]
    fn incognito_retaining_data_is_final_even_beside_an_error_or_missing_report() {
        let got = persistence_read_verdict(&[read(P, false, Some("boom")), read(I, true, None)]);
        assert!(matches!(got, Ok(((false, _), (false, _)))), "{got:?}");

        let got = persistence_read_verdict(&[read(I, true, Some("boom"))]);
        assert!(matches!(got, Ok((_, (false, _)))), "{got:?}");
    }

    #[test]
    fn read_error_or_missing_report_is_unfinished() {
        assert!(
            persistence_read_verdict(&[read(P, true, Some("boom")), read(I, false, None)]).is_err()
        );
        assert!(persistence_read_verdict(&[read(P, true, None)]).is_err());
    }

    #[test]
    fn persistent_data_lost_without_an_error_is_final() {
        let got = persistence_read_verdict(&[read(P, false, None), read(I, false, None)]);
        assert!(matches!(got, Ok(((false, _), (true, _)))), "{got:?}");
    }
}
