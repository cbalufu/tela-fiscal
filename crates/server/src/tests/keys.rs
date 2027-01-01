//! Keys in the computer's security chip. On Windows, these tests keep them in
//! Windows' software store: the calls are the same.

use super::*;
use crate::keys::{KeyStore, key_file};

#[cfg(not(windows))]
#[test]
fn a_tpm_is_only_for_windows_so_far() -> Result {
    let rig = Rig::new()?;
    for command in [REGISTER, "serve"] {
        let (ok, screen) = rig.run(&format!("{command} --key-store tpm"), &[])?;
        assert!(!ok && screen.contains("on Windows so far"), "{screen}");
    }
    assert!(!rig.folder.exists());

    // A folder that came from a Windows computer.
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    let file = key_file(&rig.folder, DeviceId::new(321)?);
    std::fs::write(&file, "Tela key in this computer's TPM: some name\n")?;
    let (ok, screen) = rig.run("status --device 321", &[])?;
    assert!(!ok && screen.contains("registered it"), "{screen}");
    std::fs::write(&file, "Tela key in this computer's TPM: \n")?;
    let (ok, screen) = rig.run("status --device 321", &[])?;
    assert!(!ok && screen.contains("damaged"), "{screen}");
    Ok(())
}

#[test]
fn a_key_store_has_to_be_one_that_exists() -> Result {
    let rig = Rig::new()?;
    let (ok, screen) = rig.run(&format!("{REGISTER} --key-store cloud"), &[])?;
    assert!(!ok && screen.contains("file or tpm"), "{screen}");
    Ok(())
}

#[test]
fn a_key_stays_where_it_was_made() -> Result {
    let rig = Rig::new()?;
    assert_eq!(
        KeyStore::of(&key_file(&rig.folder, DeviceId::new(321)?))?,
        None
    );
    let in_file = format!("{REGISTER} --key-store file");
    assert!(rig.run(&in_file, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    assert!(rig.run(&in_file, &[PASSPHRASE])?.0);
    assert_eq!(KeyStore::all_in(&rig.folder)?, [KeyStore::File]);
    Ok(())
}

#[cfg(windows)]
mod windows {
    use tela_fiscal_windows_key::{Store, WindowsKey};

    use super::*;
    use crate::api::KeyFiles;
    use tela_fiscal_service::Keys;

    const IN_TPM: &str = " --key-store tpm";

    /// Deletes the keys that a test left in Windows.
    struct Cleaned<'a>(&'a Rig);

    impl Cleaned<'_> {
        fn name(&self) -> Result<String> {
            let file = key_file(&self.0.folder, DeviceId::new(321)?);
            let content = std::fs::read_to_string(file)?;
            let (_, name) = content.split_once(": ").ok_or("no name")?;
            Ok(name.trim_end().to_owned())
        }

        fn delete(&self) -> Result {
            Ok(WindowsKey::open(Store::Software, &self.name()?)?.delete()?)
        }
    }

    impl Drop for Cleaned<'_> {
        fn drop(&mut self) {
            let _ = self.delete();
        }
    }

    #[test]
    fn a_whole_day_needs_no_passphrase() -> Result {
        let rig = Rig::new()?;
        let _cleaned = Cleaned(&rig);
        let register = format!("{REGISTER}{IN_TPM}");
        let (ok, screen) = rig.run(&register, &[KEY, "yes"])?;
        assert!(ok && screen.contains("security chip"), "{screen}");
        for command in ["test-day", "renew", "status"] {
            let (ok, screen) = rig.run(&format!("{command} --device 321"), &[])?;
            assert!(ok, "{command}: {screen}");
        }
        // Registering again keeps the key, but can't move it.
        assert!(rig.run(&register, &[])?.0);
        assert!(rig.run(REGISTER, &[])?.0);
        let (ok, screen) = rig.run(&format!("{REGISTER} --key-store file"), &[])?;
        assert!(!ok && screen.contains("can't be moved"), "{screen}");
        Ok(())
    }

    #[test]
    fn a_lost_key_says_what_to_do() -> Result {
        let rig = Rig::new()?;
        let register = format!("{REGISTER}{IN_TPM}");
        assert!(rig.run(&register, &[KEY, "yes"])?.0);
        let first = Cleaned(&rig);
        first.delete()?;
        let (ok, screen) = rig.run("status --device 321", &[])?;
        assert!(
            !ok && screen.contains("Reset Device Activation"),
            "{screen}"
        );

        std::fs::remove_file(key_file(&rig.folder, DeviceId::new(321)?))?;
        rig.fdms.reset_activation();
        let (ok, screen) = rig.run(&register, &[KEY, "yes"])?;
        assert!(ok, "{screen}");
        assert!(rig.run("test-day --device 321", &[])?.0);
        Ok(())
    }

    #[test]
    fn the_service_opens_it_without_a_passphrase() -> Result {
        let rig = Rig::new()?;
        let _cleaned = Cleaned(&rig);
        crate::files::make_private(&rig.folder)?;
        let keys = KeyFiles {
            folder: rig.folder.clone(),
            passphrase: None,
            new_keys: KeyStore::Tpm,
        };
        let id = DeviceId::new(321)?;
        assert!(keys.open(id)?.is_none());
        let made = keys.create(id)?.public_key_der()?;
        let opened = keys.open(id)?.ok_or("no key")?;
        assert_eq!(opened.public_key_der()?, made);
        // A device's only key is never replaced.
        assert!(keys.create(id).is_err());
        assert_eq!(keys.open(id)?.ok_or("no key")?.public_key_der()?, made);
        Ok(())
    }
}
