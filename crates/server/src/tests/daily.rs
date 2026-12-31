//! The everyday commands, and the files that `tela serve` needs.

use std::path::Path;

use super::api::sale;
use super::*;
use crate::files;

fn registered() -> Result<Rig> {
    let rig = Rig::new()?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    Ok(rig)
}

/// Saves a receipt to submit, and returns the command for it.
fn submit(rig: &Rig, invoice_no: &str) -> Result<String> {
    let file = rig.folder.join("receipt.json");
    // As Windows PowerShell saves it.
    std::fs::write(&file, format!("\u{feff}{}", sale(invoice_no)))?;
    Ok(format!("submit --device 321 --file {}", file.display()))
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result {
    let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
    Ok(std::fs::set_permissions(path, mode)?)
}

#[test]
fn a_day_can_be_run_by_hand() -> Result {
    let rig = registered()?;
    let (ok, screen) = rig.run("open-day --device 321", &[PASSPHRASE])?;
    assert!(ok && screen.contains("Opened day 1"), "{screen}");
    // The number has characters that an idempotency key can't have.
    let command = submit(&rig, "INV 1 é")?;
    let (ok, first) = rig.run(&command, &[PASSPHRASE])?;
    assert!(ok && first.contains("accepted receipt 1"), "{first}");
    let (ok, again) = rig.run(&command, &[PASSPHRASE])?;
    assert!(ok && again.contains("Signed receipt 1 "), "{again}");
    assert_eq!(rig.fake.receipts().len(), 1);

    // Without a connection, the receipt is still issued.
    rig.fake.fail_after(2, Fault::Refused(503, ""));
    let (ok, screen) = rig.run(&submit(&rig, "INV-2")?, &[PASSPHRASE])?;
    assert!(ok && screen.contains("Signed receipt 2"), "{screen}");
    assert!(screen.contains("sends it the next time"), "{screen}");

    let (ok, screen) = rig.run("close-day --device 321", &[PASSPHRASE])?;
    assert!(ok && screen.contains("closed day 1"), "{screen}");
    assert_eq!(rig.fake.receipts().len(), 2);
    Ok(())
}

#[test]
fn a_day_opens_while_fdms_is_too_busy() -> Result {
    for status in [408, 429, 503] {
        let rig = registered()?;
        rig.fdms.trouble(Trouble::Refused(status));
        let (ok, screen) = rig.run("open-day --device 321", &[PASSPHRASE])?;
        assert!(ok && screen.contains("Opened day 1"), "{status}: {screen}");
    }
    let rig = registered()?;
    rig.fdms.trouble(Trouble::Refused(403));
    assert!(!rig.run("open-day --device 321", &[PASSPHRASE])?.0);
    Ok(())
}

#[test]
fn nothing_is_signed_while_the_clock_is_far_ahead() -> Result {
    let rig = registered()?;
    rig.fdms.set_date("Thu, 01 Jan 1970 00:00:00 GMT");
    let (ok, screen) = rig.run("open-day --device 321", &[PASSPHRASE])?;
    assert!(!ok && screen.contains("ahead of ZIMRA's"), "{screen}");
    // Behind is no reason to stop.
    rig.fdms.set_date("Tue, 01 Jan 2999 00:00:00 GMT");
    assert!(rig.run("open-day --device 321", &[PASSPHRASE])?.0);
    let command = submit(&rig, "INV-1")?;
    rig.fdms.set_date("Thu, 01 Jan 1970 00:00:00 GMT");
    let (ok, screen) = rig.run(&command, &[PASSPHRASE])?;
    assert!(!ok && screen.contains("ahead of ZIMRA's"), "{screen}");
    assert_eq!(rig.fake.receipts().len(), 0);
    Ok(())
}

#[test]
fn a_day_near_its_limit_is_mentioned() -> Result {
    // Warns from the start.
    let hours = r#""taxPayerDayMaxHrs": 24, "taxpayerDayEndNotificationHrs": 24"#;
    let config = CONFIG.replace(r#""taxPayerDayMaxHrs": 24"#, hours);
    let rig = Rig::with(&config, None)?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    assert!(rig.run("open-day --device 321", &[PASSPHRASE])?.0);
    for command in [submit(&rig, "INV-1")?, "status --device 321".to_owned()] {
        let (ok, screen) = rig.run(&command, &[PASSPHRASE])?;
        assert!(ok && screen.contains("Close day 1 soon"), "{screen}");
    }
    Ok(())
}

#[test]
fn any_invoice_number_can_be_submitted_twice() -> Result {
    let rig = registered()?;
    assert!(rig.run("open-day --device 321", &[PASSPHRASE])?.0);
    for (no, invoice_no) in (1..).zip(["ዕ".repeat(50), "😀".repeat(25), "é".repeat(50)]) {
        let command = submit(&rig, &invoice_no)?;
        for _ in 0..2 {
            let (ok, screen) = rig.run(&command, &[PASSPHRASE])?;
            let signed = format!("Signed receipt {no} ");
            assert!(ok && screen.contains(&signed), "{screen}");
        }
    }
    Ok(())
}

#[test]
fn a_support_export_gives_nothing_private_away() -> Result {
    let rig = registered()?;
    assert!(rig.run("open-day --device 321", &[PASSPHRASE])?.0);
    assert!(rig.run(&submit(&rig, "INV-77")?, &[PASSPHRASE])?.0);
    let file = rig.folder.join("export.json");
    let command = format!("support-export --device 321 --output {}", file.display());
    let (ok, screen) = rig.run(&command, &[PASSPHRASE])?;
    assert!(ok, "{screen}");
    let export = std::fs::read_to_string(&file)?;
    assert!(export.contains("\"accepted\""), "{export}");
    for private in [
        "Rudo",
        "2000000001",
        "1234567890",
        "11.55",
        "Bread",
        "INV-77",
        "SN-1",
        "321",
        "example.com",
        PASSPHRASE,
        KEY,
    ] {
        assert!(!export.contains(private), "{private} is in {export}");
    }
    // It never replaces a file.
    assert!(!rig.run(&command, &[PASSPHRASE])?.0);
    Ok(())
}

#[test]
fn a_folder_in_use_is_explained() -> Result {
    let rig = registered()?;
    let _engine = tela_fiscal_engine::Engine::open(rig.folder.join("tela.db"))?;
    for command in ["status --device 321", "serve"] {
        let (ok, screen) = rig.run(command, &[])?;
        assert!(!ok && screen.contains("another Tela is using"), "{screen}");
    }
    Ok(())
}

#[test]
fn serve_refuses_a_wrong_passphrase_and_a_bad_port() -> Result {
    let rig = registered()?;
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))?
        .local_addr()?
        .port();
    let (ok, screen) = rig.run(&format!("serve --port {port}"), &["not the passphrase"])?;
    assert!(
        !ok && screen.contains("device 321 can't be opened"),
        "{screen}"
    );
    let (ok, screen) = rig.run("serve --port 0", &[])?;
    assert!(!ok && screen.contains("1 to 65535"), "{screen}");
    Ok(())
}

#[test]
fn the_token_is_made_once_and_kept_private() -> Result {
    let rig = Rig::new()?;
    files::make_private(&rig.folder)?;
    let token = files::token(&rig.folder)?;
    assert_eq!(token.len(), 64);
    assert_eq!(files::token(&rig.folder)?, token);
    let path = files::token_file(&rig.folder);
    #[cfg(unix)]
    {
        let mode = std::os::unix::fs::MetadataExt::mode(&std::fs::metadata(&path)?);
        assert_eq!(mode & 0o777, 0o600);
        set_mode(&path, 0o644)?;
        assert!(files::token(&rig.folder).is_err());
        set_mode(&path, 0o600)?;
    }
    std::fs::write(&path, "")?;
    assert!(files::token(&rig.folder).is_err());
    std::fs::remove_file(&path)?;
    assert_ne!(files::token(&rig.folder)?, token);
    Ok(())
}

#[test]
fn a_passphrase_file_has_to_be_private_and_somewhere_else() -> Result {
    let (rig, other) = (Rig::new()?, Rig::new()?);
    files::make_private(&rig.folder)?;
    files::make_private(&other.folder)?;
    let save = |folder: &Path| -> Result<PathBuf> {
        let path = folder.join("passphrase");
        files::write_private(&path, format!("{PASSPHRASE}\r\n").as_bytes())?;
        Ok(path)
    };
    let path = save(&other.folder)?;
    assert_eq!(files::passphrase(&path, &rig.folder)?.as_str(), PASSPHRASE);
    // As Windows PowerShell saves it, and as it does without an encoding.
    std::fs::write(&path, format!("\u{feff}{PASSPHRASE}\r\n"))?;
    assert_eq!(files::passphrase(&path, &rig.folder)?.as_str(), PASSPHRASE);
    std::fs::write(&path, b"\xFF\xFEc\0o\0")?;
    let error = files::passphrase(&path, &rig.folder).err();
    assert!(error.is_some_and(|error| error.to_string().contains("UTF-8")));
    #[cfg(unix)]
    {
        set_mode(&path, 0o644)?;
        assert!(files::passphrase(&path, &rig.folder).is_err());
    }
    assert!(files::passphrase(&save(&rig.folder)?, &rig.folder).is_err());
    // Someone may put the passphrase itself in the command.
    let error = files::passphrase(Path::new(PASSPHRASE), &rig.folder).err();
    assert!(error.is_some_and(|error| !error.to_string().contains(PASSPHRASE)));
    Ok(())
}
