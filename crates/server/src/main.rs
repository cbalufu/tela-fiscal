//! `tela`: Tela's command line and local API.
//!
//! It registers a device with ZIMRA's **test** system, issues receipts, opens
//! and closes days, and runs the local HTTP API. It can't reach production.

mod commands;
mod files;
mod http;
mod json;
mod problem;
mod service;
mod setup;
mod support;
mod terminal;
mod test_day;
#[cfg(test)]
mod tests;

use std::process::ExitCode;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match commands::run(&arguments, &mut terminal::Terminal, &Into::into) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tela: {error}");
            ExitCode::FAILURE
        }
    }
}
