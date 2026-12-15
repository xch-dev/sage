use std::time::Duration;

use serde::Deserialize;
use tauri::{AppHandle, Listener, State};
use tokio::sync::oneshot;
use tokio::time::timeout;

use super::super::runtime::{start_test_app, stop_test_apps, unique_run_id};
use super::super::store::SandboxAppResult;
use super::super::types::SandboxIsolationProbeResult;
use super::poll::poll_isolation;
use crate::{
    AppsHostState, BUILTIN_STORAGE_ISOLATION_INCOGNITO_ID, BUILTIN_STORAGE_ISOLATION_PERSISTENT_ID,
    get_sage_webview,
};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostIsolationSeedResult {
    run_id: String,
    local_storage_seeded: bool,
    indexed_db_seeded: bool,
    error: Option<String>,
}

async fn seed_host_isolation_probe(app: &AppHandle, run_id: &str) -> Result<(), String> {
    let webview = get_sage_webview(app)?;
    let event_name = format!("sage:sandbox-host-seed:{run_id}");
    let event_name_json = serde_json::to_string(&event_name)
        .map_err(|err| format!("failed to encode isolation seed event name: {err}"))?;
    let run_id_json = serde_json::to_string(run_id)
        .map_err(|err| format!("failed to encode isolation probe value: {err}"))?;

    let (sender, receiver) = oneshot::channel();
    let listener_id = webview.once(event_name.clone(), move |event| {
        let _ = sender.send(event.payload().to_string());
    });

    let script = format!(
        r"(async function () {{
  const eventName = {event_name_json};
  const runId = {run_id_json};
  const result = {{
    runId,
    localStorageSeeded: false,
    indexedDbSeeded: false,
    error: null,
  }};

  function errorMessage(error) {{
    return error instanceof Error ? error.message : String(error);
  }}

  function seedIndexedDb() {{
    return new Promise((resolve, reject) => {{
      let db = null;
      let settled = false;

      function closeDb() {{
        try {{ db?.close(); }} catch {{}}
      }}

      function fail(error) {{
        if (settled) return;
        settled = true;
        closeDb();
        reject(error);
      }}

      function succeed(value) {{
        if (settled) return;
        settled = true;
        closeDb();
        resolve(value);
      }}

      let open;
      try {{
        open = indexedDB.open('sage_probe_db', 1);
      }} catch (error) {{
        fail(error);
        return;
      }}

      open.onerror = () => fail(open.error ?? new Error('IndexedDB open failed'));
      open.onblocked = () => fail(new Error('IndexedDB open was blocked'));
      open.onupgradeneeded = () => {{
        try {{
          const upgradeDb = open.result;
          if (!upgradeDb.objectStoreNames.contains('probe_store')) {{
            upgradeDb.createObjectStore('probe_store');
          }}
        }} catch (error) {{
          try {{ open.transaction?.abort(); }} catch {{}}
          fail(error);
        }}
      }};
      open.onsuccess = () => {{
        try {{
          db = open.result;
          if (!db.objectStoreNames.contains('probe_store')) {{
            fail(new Error('IndexedDB probe store is missing'));
            return;
          }}

          const writeTx = db.transaction('probe_store', 'readwrite');
          writeTx.objectStore('probe_store').put(runId, 'sage_probe_key');
          writeTx.onerror = () =>
            fail(writeTx.error ?? new Error('IndexedDB probe write failed'));
          writeTx.onabort = () =>
            fail(writeTx.error ?? new Error('IndexedDB probe write was aborted'));
          writeTx.oncomplete = () => {{
            try {{
              const readTx = db.transaction('probe_store', 'readonly');
              const read = readTx.objectStore('probe_store').get('sage_probe_key');
              read.onerror = () =>
                fail(read.error ?? new Error('IndexedDB probe verification failed'));
              read.onsuccess = () => succeed(read.result === runId);
            }} catch (error) {{
              fail(error);
            }}
          }};
        }} catch (error) {{
          fail(error);
        }}
      }};
    }});
  }}

  try {{
    localStorage.setItem('sage_probe_local_storage', runId);
    result.localStorageSeeded =
      localStorage.getItem('sage_probe_local_storage') === runId;
    if (!result.localStorageSeeded) {{
      throw new Error('localStorage probe verification failed');
    }}

    result.indexedDbSeeded = await seedIndexedDb();
    if (!result.indexedDbSeeded) {{
      throw new Error('IndexedDB probe verification failed');
    }}
  }} catch (error) {{
    result.error = errorMessage(error);
  }}

  await window.__TAURI__.event.emit(eventName, result);
}})();"
    );

    if let Err(err) = webview.eval(script) {
        webview.unlisten(listener_id);
        return Err(format!("failed to seed host isolation probe data: {err}"));
    }

    let payload = match timeout(
        Duration::from_millis(super::PROBE_TIMEOUT_MS as u64),
        receiver,
    )
    .await
    {
        Ok(Ok(payload)) => payload,
        Ok(Err(_)) => {
            return Err("host isolation seed acknowledgement channel closed".into());
        }
        Err(_) => {
            webview.unlisten(listener_id);
            return Err("timed out waiting for host isolation seed acknowledgement".into());
        }
    };

    let result: HostIsolationSeedResult = serde_json::from_str(&payload)
        .map_err(|err| format!("invalid host isolation seed acknowledgement: {err}"))?;

    if result.run_id != run_id {
        return Err("host isolation seed acknowledgement had the wrong run ID".into());
    }

    if let Some(error) = result.error {
        return Err(format!("failed to seed host isolation probe data: {error}"));
    }

    if !result.local_storage_seeded || !result.indexed_db_seeded {
        return Err("host isolation probe data could not be verified".into());
    }

    Ok(())
}

pub(in crate::sandbox) async fn run_isolation_test(
    app: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
) -> Result<(bool, Option<String>), String> {
    let run_id = unique_run_id("sandbox-isolation");
    let app_ids = [
        BUILTIN_STORAGE_ISOLATION_PERSISTENT_ID,
        BUILTIN_STORAGE_ISOLATION_INCOGNITO_ID,
    ];

    stop_test_apps(app, apps_state, &app_ids).await?;

    seed_host_isolation_probe(app, &run_id).await?;

    let probe_result = async {
        start_test_app(
            app,
            apps_state,
            BUILTIN_STORAGE_ISOLATION_PERSISTENT_ID,
            &[("runId", run_id.clone())],
        )
        .await?;
        start_test_app(
            app,
            apps_state,
            BUILTIN_STORAGE_ISOLATION_INCOGNITO_ID,
            &[("runId", run_id.clone())],
        )
        .await?;

        poll_isolation(apps_state, &run_id, 2, super::PROBE_TIMEOUT_MS).await
    }
    .await;

    let stop_result = stop_test_apps(app, apps_state, &app_ids).await;
    let results = probe_result?;
    stop_result?;

    isolation_verdict(&results)
}

/// The isolation capability's verdict from both probe apps' reports.
///
/// A probe app seeing the host's probe data is what this probe exists to catch, so both reports
/// are checked for it first, and it is a final verdict (`Ok(false)`). A missing report or a probe
/// app that reported an error says nothing about the sandbox: the probe could not finish (`Err`),
/// so the runner may try again.
fn isolation_verdict(
    results: &[SandboxAppResult<SandboxIsolationProbeResult>],
) -> Result<(bool, Option<String>), String> {
    let labelled = [
        ("persistent", BUILTIN_STORAGE_ISOLATION_PERSISTENT_ID),
        ("incognito", BUILTIN_STORAGE_ISOLATION_INCOGNITO_ID),
    ]
    .map(|(label, app_id)| (label, results.iter().find(|r| r.app_id == app_id)));

    for (label, result) in labelled {
        if let Some(result) = result
            && (result.data.local_storage_visible || result.data.indexed_db_visible)
        {
            return Ok((
                false,
                Some(format!(
                    "{label} probe was able to observe Sage probe data."
                )),
            ));
        }
    }

    for (label, result) in labelled {
        let Some(result) = result else {
            return Err(format!("Missing {label} isolation result."));
        };

        if let Some(error) = &result.data.error {
            return Err(format!("{label} isolation probe reported error: {error}"));
        }
    }

    Ok((
        true,
        Some(
            "Both sandbox probe modes were unable to observe the seeded Sage host probe data."
                .into(),
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(
        app_id: &str,
        visible: bool,
        error: Option<&str>,
    ) -> SandboxAppResult<SandboxIsolationProbeResult> {
        SandboxAppResult {
            app_id: app_id.into(),
            data: SandboxIsolationProbeResult {
                run_id: "r".into(),
                local_storage_visible: visible,
                indexed_db_visible: false,
                error: error.map(str::to_string),
            },
        }
    }

    const P: &str = BUILTIN_STORAGE_ISOLATION_PERSISTENT_ID;
    const I: &str = BUILTIN_STORAGE_ISOLATION_INCOGNITO_ID;

    #[test]
    fn both_isolated_passes() {
        let got = isolation_verdict(&[report(P, false, None), report(I, false, None)]);
        assert!(matches!(got, Ok((true, _))), "{got:?}");
    }

    #[test]
    fn either_app_seeing_either_store_is_final() {
        let mut indexed_db = report(I, false, None);
        indexed_db.data.indexed_db_visible = true;
        let got = isolation_verdict(&[report(P, false, None), indexed_db]);
        assert!(
            matches!(got, Ok((false, Some(ref m))) if m.starts_with("incognito")),
            "{got:?}"
        );

        let got = isolation_verdict(&[report(P, true, None), report(I, false, None)]);
        assert!(
            matches!(got, Ok((false, Some(ref m))) if m.starts_with("persistent")),
            "{got:?}"
        );
    }

    #[test]
    fn seen_host_data_is_final_even_beside_an_error_or_missing_report() {
        let got = isolation_verdict(&[report(P, false, Some("boom")), report(I, true, None)]);
        assert!(
            matches!(got, Ok((false, Some(ref m))) if m.contains("observe")),
            "{got:?}"
        );

        let got = isolation_verdict(&[report(I, true, None)]);
        assert!(matches!(got, Ok((false, _))), "{got:?}");
    }

    #[test]
    fn error_or_missing_report_is_unfinished() {
        assert!(
            isolation_verdict(&[report(P, false, Some("boom")), report(I, false, None)]).is_err()
        );
        assert!(isolation_verdict(&[report(P, false, None)]).is_err());
    }
}
