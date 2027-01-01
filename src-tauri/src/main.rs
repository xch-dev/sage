// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(not(mobile))]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == sage_lib::AGENT_LAUNCHER_FLAG)
    {
        return sage_lib::run_agent_launcher();
    }

    sage_lib::run();
    ExitCode::SUCCESS
}
