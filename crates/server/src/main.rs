//! `tela`: Tela's command line.
//!
//! For now it registers a device with ZIMRA's **test** system, renews its
//! certificate, shows where it stands and runs a whole test day. It can't reach production.

mod commands;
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
