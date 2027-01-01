//! The same calls with Windows' software store, which every machine has, and
//! with the chip itself where there is one.

use std::error::Error;
use std::sync::atomic::{AtomicU32, Ordering};

use tela_fiscal_core::{KeyProtection, Signer, sign_checked};
use windows_sys::Win32::Security::Cryptography::BCRYPT_ECCPRIVATE_BLOB;

use crate::{Store, WindowsKey, WindowsKeyError};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

fn new_name() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let no = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("Tela test {} {no}", std::process::id())
}

fn works(store: Store, protection: KeyProtection) -> Result {
    let name = new_name();
    let missing = WindowsKey::open(store, &name);
    assert!(
        matches!(missing, Err(WindowsKeyError::Missing)),
        "{missing:?}"
    );

    let key = WindowsKey::create(store, &name)?;
    assert_eq!(key.protection(), protection);
    let public_key = key.public_key_der()?;
    assert!(key.export(BCRYPT_ECCPRIVATE_BLOB).is_err());
    drop(key);

    let key = WindowsKey::open(store, &name)?;
    assert_eq!(key.public_key_der()?, public_key);
    // The engine signs receipts and connections on threads of their own.
    std::thread::scope(|scope| {
        let all: Vec<_> = (0..4)
            .map(|no| {
                scope.spawn({
                    let key = &key;
                    move || sign_checked(key, &[no; 32]).is_ok()
                })
            })
            .collect();
        for one in all {
            assert!(one.join().is_ok_and(|signed| signed));
        }
    });

    // A second key under the same name is refused, and the first one stays.
    assert!(WindowsKey::create(store, &name).is_err());
    assert_eq!(
        WindowsKey::open(store, &name)?.public_key_der()?,
        public_key
    );

    key.delete()?;
    assert!(matches!(
        WindowsKey::open(store, &name),
        Err(WindowsKeyError::Missing)
    ));
    Ok(())
}

#[test]
fn windows_keeps_a_key_in_software() -> Result {
    works(Store::Software, KeyProtection::Software)
}

/// `cargo test -p tela-fiscal-windows-key -- --ignored`
#[test]
#[ignore = "needs a computer with a TPM"]
fn windows_keeps_a_key_in_the_chip() -> Result {
    works(Store::Tpm, KeyProtection::Hardware)
}
