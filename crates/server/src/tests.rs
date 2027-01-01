//! The commands, against a stand-in for FDMS and a person who types.

mod api;
mod daily;
mod keys;

use std::collections::VecDeque;
use std::error::Error;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use fake_fdms::https::{Device, HttpsFdms, TLS12, TLS13, Trouble};
use fake_fdms::{FakeFdms, Fault};
use tela_fiscal_engine::Server;
use tela_fiscal_engine::core::DeviceId;
use zeroize::Zeroizing;

use crate::commands::run;
use crate::terminal::Person;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

const KEY: &str = "12AXC178";
const PASSPHRASE: &str = "correct horse battery";
const CONFIG: &str = r#"{
    "taxPayerTIN": "1234567890", "vatNumber": "123456789", "deviceOperatingMode": "Online",
    "taxPayerDayMaxHrs": 24, "qrUrl": "https://example.com", "certificateValidTill": "2036-06-30",
    "applicableTaxes": [
        {"taxID": 1, "taxPercent": 14.5, "validFrom": "2023-01-01", "validTill": "2023-12-31"},
        {"taxID": 2, "taxPercent": 0, "validFrom": "2023-01-01"},
        {"taxID": 3, "taxPercent": 15.5, "validFrom": "2023-01-01T00:00:00"}
    ]
}"#;

/// Answers questions in order, and remembers what was on the screen.
#[derive(Default)]
struct Typist {
    answers: VecDeque<String>,
    screen: String,
}

impl Person for Typist {
    fn tell(&mut self, text: &str) {
        self.screen.push_str(text);
    }

    fn ask_secret(&mut self, question: &str) -> io::Result<Zeroizing<String>> {
        self.ask(question).map(Zeroizing::new)
    }

    fn wait(&mut self, _: u64) {}

    fn ask(&mut self, question: &str) -> io::Result<String> {
        self.screen.push_str(question);
        self.answers
            .pop_front()
            .ok_or_else(|| io::Error::other(format!("not expected: {question}")))
    }
}

struct Rig {
    fake: Arc<FakeFdms>,
    fdms: HttpsFdms,
    folder: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

impl Rig {
    fn new() -> Result<Self> {
        Self::with(CONFIG, None)
    }

    /// With this config, and only taking signatures by this key.
    fn with(config: &str, public_key: Option<Vec<u8>>) -> Result<Self> {
        Self::for_device(321, config, public_key)
    }

    fn for_device(id: u32, config: &str, public_key: Option<Vec<u8>>) -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let no = NEXT.fetch_add(1, Ordering::Relaxed);
        let id = DeviceId::new(id)?;
        let device = Device {
            id,
            serial_no: "SN-1".to_owned(),
            activation_key: KEY.to_owned(),
            config: config.to_owned(),
        };
        let fake = Arc::new(FakeFdms::new(id, public_key));
        Ok(Self {
            fdms: HttpsFdms::start(Arc::clone(&fake), device, &[&TLS13, &TLS12])?,
            fake,
            folder: std::env::temp_dir().join(format!("tela-cli-{}-{no}", std::process::id())),
        })
    }

    /// Runs a command, typing these answers. Returns the screen, with the error
    /// at the end if there was one.
    fn run(&self, command: &str, answers: &[&str]) -> Result<(bool, String)> {
        self.run_in(self.folder.to_str().ok_or("bad path")?, command, answers)
    }

    fn run_in(&self, folder: &str, command: &str, answers: &[&str]) -> Result<(bool, String)> {
        let mut arguments: Vec<String> = command.split(' ').map(str::to_owned).collect();
        arguments.extend(["--folder".to_owned(), folder.to_owned()]);
        let server = Server::stand_in(self.fdms.address(), self.fdms.root()).ok_or("no server")?;
        let mut typist = Typist {
            answers: answers.iter().map(|&answer| answer.to_owned()).collect(),
            ..Typist::default()
        };
        let result = run(&arguments, &mut typist, &|_| server.clone());
        if let Err(error) = &result {
            typist.screen.push_str(&error.to_string());
        }
        assert!(!typist.screen.contains(KEY), "{}", typist.screen);
        assert!(!typist.screen.contains(PASSPHRASE), "{}", typist.screen);
        Ok((result.is_ok(), typist.screen))
    }
}

const REGISTER: &str = "register --device 321 --serial SN-1 --model-name Server --model-version v1";

#[test]
fn a_device_is_registered_then_renewed() -> Result {
    let rig = Rig::new()?;
    let (ok, screen) = rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?;
    assert!(ok, "{screen}");
    assert!(screen.contains("Example Traders"), "{screen}");
    assert!(screen.contains("TEST system as device 321"), "{screen}");
    // Nothing secret is left lying around.
    for file in std::fs::read_dir(&rig.folder)? {
        let bytes = std::fs::read(file?.path())?;
        for secret in [KEY, PASSPHRASE, "BEGIN PRIVATE KEY"] {
            let found = bytes
                .windows(secret.len())
                .any(|part| part == secret.as_bytes());
            assert!(!found);
        }
    }

    let (ok, screen) = rig.run("renew --device 321", &[PASSPHRASE])?;
    assert!(ok && screen.contains("Renewed"), "{screen}");
    let (ok, screen) = rig.run("status --device 321", &[PASSPHRASE])?;
    assert!(ok && screen.contains("none yet (closed)"), "{screen}");
    let (ok, _) = rig.run("status --device 321", &["not the passphrase"])?;
    assert!(!ok);
    // Registering again only finishes what is there.
    let (ok, screen) = rig.run(REGISTER, &[PASSPHRASE])?;
    assert!(ok, "{screen}");
    Ok(())
}

#[test]
fn a_device_registered_elsewhere_since_can_be_registered_again() -> Result {
    let rig = Rig::new()?;
    let answers = [KEY, "yes", PASSPHRASE, PASSPHRASE];
    assert!(rig.run(REGISTER, &answers)?.0);
    // Someone registers it from another folder.
    rig.fdms.reset_activation();
    let elsewhere = rig.folder.join("elsewhere");
    let elsewhere = elsewhere.to_str().ok_or("bad path")?;
    assert!(rig.run_in(elsewhere, REGISTER, &answers)?.0);

    let (ok, screen) = rig.run("status --device 321", &[PASSPHRASE])?;
    assert!(!ok && screen.contains("only takes the latest"), "{screen}");
    rig.fdms.reset_activation();
    let (ok, screen) = rig.run(REGISTER, &[PASSPHRASE, KEY, "yes"])?;
    assert!(ok, "{screen}");
    Ok(())
}

#[test]
fn a_device_without_its_key_can_be_registered_again() -> Result {
    let rig = Rig::new()?;
    let answers = [KEY, "yes", PASSPHRASE, PASSPHRASE];
    assert!(rig.run(REGISTER, &answers)?.0);
    assert!(rig.run("test-day --device 321", &[PASSPHRASE])?.0);
    // Lost, or moved away because no one knows its passphrase.
    std::fs::remove_file(rig.folder.join("device-321.key"))?;
    rig.fdms.reset_activation();
    let (ok, screen) = rig.run(REGISTER, &answers)?;
    assert!(ok && screen.contains("signing key is not"), "{screen}");
    // It carries on after the receipts it has.
    let (ok, screen) = rig.run("test-day --device 321", &[PASSPHRASE])?;
    assert!(ok && screen.contains("Signed receipt 4"), "{screen}");
    Ok(())
}

#[test]
fn registering_again_changes_the_model() -> Result {
    let rig = Rig::new()?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    assert!(rig.run(&REGISTER.replace("v1", "v2"), &[PASSPHRASE])?.0);
    assert!(rig.run("status --device 321", &[PASSPHRASE])?.0);
    let seen = rig.fdms.seen();
    let last = seen.last().ok_or("nothing was sent")?;
    let version = ("devicemodelversion".to_owned(), "v2".to_owned());
    assert!(last.headers.contains(&version), "{:?}", last.headers);
    // Its certificate still has the serial number, and is renewed with it.
    assert!(rig.run(&REGISTER.replace("SN-1", "SN-2"), &[PASSPHRASE])?.0);
    let (ok, screen) = rig.run("renew --device 321", &[PASSPHRASE])?;
    assert!(ok, "{screen}");
    Ok(())
}

#[test]
fn a_whole_test_day_runs_and_can_run_again() -> Result {
    let rig = Rig::new()?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    let (ok, screen) = rig.run("test-day --device 321", &[PASSPHRASE])?;
    assert!(ok && screen.contains("closed day 1"), "{screen}");
    // The highest rate is used, and rounded once for each tax, halves up.
    for expected in [
        "tax 3 (15.50%) and tax 2 (0.00%)",
        "USD 13.32, with 1.04 tax",
        "USD -4.44, with -0.60 tax",
        "USD 3.47, with 0.47 tax",
    ] {
        assert!(screen.contains(expected), "{screen}");
    }
    assert_eq!(rig.fake.receipts().len(), 3);
    let two = "test-day --device 321 --second-currency ZWG";
    let (ok, screen) = rig.run(two, &[PASSPHRASE])?;
    assert!(ok && screen.contains("closed day 2"), "{screen}");
    assert_eq!(rig.fake.receipts().len(), 9);
    Ok(())
}

#[test]
fn a_test_day_charges_no_vat_for_someone_who_is_not_registered() -> Result {
    let rig = Rig::with(&CONFIG.replace(r#""vatNumber": "123456789", "#, ""), None)?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    let (ok, screen) = rig.run("test-day --device 321", &[PASSPHRASE])?;
    assert!(ok && screen.contains("closed day 1"), "{screen}");
    Ok(())
}

#[test]
fn numbers_used_by_other_software_are_not_used_again() -> Result {
    let answers = [KEY, "yes", PASSPHRASE, PASSPHRASE];
    let rig = Rig::new()?;
    rig.fake.used_before(431);
    let (ok, screen) = rig.run(&format!("{REGISTER} --last-receipt 431"), &answers)?;
    assert!(ok && screen.contains("after receipt 431"), "{screen}");
    let (ok, screen) = rig.run("test-day --device 321", &[PASSPHRASE])?;
    assert!(ok && screen.contains("Signed receipt 432"), "{screen}");
    // Now it is too late to skip any.
    let again = |no| rig.run(&format!("{REGISTER} --last-receipt {no}"), &[PASSPHRASE]);
    assert!(again("431")?.0);
    let (ok, screen) = again("500")?;
    assert!(!ok && screen.contains("already"), "{screen}");

    // FDMS's number counts if it is the higher one.
    let elsewhere = rig.folder.join("elsewhere");
    let elsewhere = elsewhere.to_str().ok_or("bad path")?;
    rig.fdms.reset_activation();
    let command = format!("{REGISTER} --last-receipt 5");
    let (ok, screen) = rig.run_in(elsewhere, &command, &answers)?;
    assert!(ok && screen.contains("after receipt 434"), "{screen}");
    for bad in ["0", "x"] {
        assert!(!rig.run(&format!("{REGISTER} --last-receipt {bad}"), &[])?.0);
    }
    Ok(())
}

#[test]
fn a_device_from_other_software_carries_on_from_its_last_day() -> Result {
    let rig = Rig::new()?;
    // The other software registered it, so its key is used up.
    let elsewhere = rig.folder.join("elsewhere");
    let elsewhere = elsewhere.to_str().ok_or("bad path")?;
    let answers = [KEY, "yes", PASSPHRASE, PASSPHRASE];
    assert!(rig.run_in(elsewhere, REGISTER, &answers)?.0);
    rig.fake.closed_before(41, 207);
    let command = format!("{REGISTER} --last-receipt 207");
    let (ok, screen) = rig.run(&command, &answers)?;
    assert!(!ok && screen.contains("DEV02"), "{screen}");

    rig.fdms.reset_activation();
    let (ok, screen) = rig.run(&command, &answers)?;
    let said = "after receipt 207 and day 41";
    assert!(ok && screen.contains(said), "{screen}");

    // Stopped after the invoice, then run again.
    rig.fake.fail_after(4, Fault::Refused(503, ""));
    assert!(!rig.run("test-day --device 321", &[PASSPHRASE])?.0);
    let (ok, screen) = rig.run("test-day --device 321", &[PASSPHRASE])?;
    assert!(ok && screen.contains("closed day 42"), "{screen}");
    let two = "test-day --device 321 --second-currency ZWG";
    let (ok, screen) = rig.run(two, &[PASSPHRASE])?;
    assert!(ok && screen.contains("closed day 43"), "{screen}");

    let receipts = rig.fake.receipts();
    let numbers: Vec<_> = receipts
        .iter()
        .map(|it| (it.day_no, it.global_no))
        .collect();
    let first = (208..=210).map(|no| (42, no));
    let expected: Vec<_> = first.chain((211..=216).map(|no| (43, no))).collect();
    assert_eq!(numbers, expected);
    assert!(receipts.iter().all(|it| it.problems.is_empty()));
    Ok(())
}

#[test]
fn an_interrupted_test_day_carries_on_without_repeating_a_receipt() -> Result {
    let rig = Rig::new()?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    // The compare, the opening, the status and the invoice get through.
    rig.fake.fail_after(4, Fault::Refused(503, ""));
    let (ok, screen) = rig.run("test-day --device 321", &[PASSPHRASE])?;
    assert!(!ok && screen.contains("503"), "{screen}");
    rig.fake.fail_after(4, Fault::AnswerLost);
    let (ok, screen) = rig.run("test-day --device 321", &[PASSPHRASE])?;
    assert!(ok && screen.contains("Carrying on"), "{screen}");
    assert_eq!(rig.fake.receipts().len(), 3);
    Ok(())
}

#[test]
fn saying_no_uses_nothing_up() -> Result {
    let rig = Rig::new()?;
    let (ok, screen) = rig.run(REGISTER, &[KEY, "no"])?;
    assert!(!ok && screen.contains("was not used"), "{screen}");
    let used = rig
        .fdms
        .seen()
        .iter()
        .any(|seen| seen.line.ends_with("RegisterDevice"));
    assert!(!used);
    Ok(())
}

#[test]
fn a_lost_answer_keeps_the_key_file() -> Result {
    let rig = Rig::new()?;
    rig.fdms.trouble(Trouble::AnswerLost);
    let (ok, _) = rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?;
    assert!(!ok);
    let (ok, screen) = rig.run(REGISTER, &[KEY])?;
    assert!(
        !ok && screen.contains("Reset Device Activation"),
        "{screen}"
    );
    rig.fdms.reset_activation();
    let (ok, screen) = rig.run(REGISTER, &[KEY, "yes", PASSPHRASE])?;
    assert!(ok, "{screen}");
    Ok(())
}

#[test]
fn a_refused_registration_can_simply_be_run_again() -> Result {
    let rig = Rig::new()?;
    let answers = [KEY, "yes", PASSPHRASE, PASSPHRASE];
    // Refused at the first question: nothing is kept, not even a passphrase.
    let (ok, screen) = rig.run(REGISTER, &["00000000"])?;
    assert!(!ok && screen.contains("DEV02"), "{screen}");
    assert!(!rig.folder.join("device-321.key").exists());
    // Refused at the last step: the signing key is kept, with its passphrase.
    rig.fdms.trouble(Trouble::Refused(422));
    assert!(!rig.run(REGISTER, &answers)?.0);
    let (ok, screen) = rig.run(REGISTER, &[KEY, "yes", PASSPHRASE])?;
    assert!(ok && screen.contains("Registered as"), "{screen}");
    Ok(())
}

#[test]
fn a_key_in_the_command_is_refused_before_anything_is_sent() -> Result {
    let rig = Rig::new()?;
    for option in ["--activation-key 12AXC178", "--activation-key=12AXC178"] {
        let (ok, screen) = rig.run(&format!("{REGISTER} {option}"), &[])?;
        assert!(!ok && screen.contains("never put a key"), "{screen}");
    }
    // Misplaced ones aren't repeated either, which `run` checks.
    assert!(!rig.run(&format!("{REGISTER} {KEY}"), &[])?.0);
    assert!(!rig.run(KEY, &[])?.0);
    assert!(rig.fdms.seen().is_empty());
    Ok(())
}
