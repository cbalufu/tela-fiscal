//! Talking to the person at the keyboard.

use std::io::{self, Write};
use std::time::Duration;

use zeroize::Zeroizing;

/// Whoever is asked. Tests answer for themselves.
pub(crate) trait Person {
    fn tell(&mut self, text: &str);
    /// Asks for something that must not be seen on the screen.
    fn ask_secret(&mut self, question: &str) -> io::Result<Zeroizing<String>>;
    fn ask(&mut self, question: &str) -> io::Result<String>;
    fn wait(&mut self, seconds: u64);
}

pub(crate) struct Terminal;

impl Person for Terminal {
    fn tell(&mut self, text: &str) {
        println!("{text}");
    }

    fn ask_secret(&mut self, question: &str) -> io::Result<Zeroizing<String>> {
        rpassword::prompt_password(format!("{question}: ")).map(Zeroizing::new)
    }

    fn ask(&mut self, question: &str) -> io::Result<String> {
        print!("{question}: ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        Ok(answer.trim().to_owned())
    }

    fn wait(&mut self, seconds: u64) {
        std::thread::sleep(Duration::from_secs(seconds));
    }
}
