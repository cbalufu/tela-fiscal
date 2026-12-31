//! Runs the stand-in for FDMS until its input ends, for tests that aren't in Rust, such
//! as the one for Android. The device and the taxpayer are made up.
//!
//! It prints its address on the first line, then its root certificate as PEM. At the end it
//! prints how many receipts it has, and how often it was asked to close the day.

use std::error::Error;
use std::io::{Read, stdin};
use std::sync::Arc;

use fake_fdms::FakeFdms;
use fake_fdms::https::{Device, HttpsFdms, TLS12, TLS13};
use tela_fiscal_core::DeviceId;

const CONFIG: &str = r#"{
    "taxPayerTIN": "1234567890", "vatNumber": "123456789", "deviceOperatingMode": "Online",
    "taxPayerDayMaxHrs": 24, "qrUrl": "https://example.com", "certificateValidTill": "2036-06-30",
    "applicableTaxes": [
        {"taxID": 2, "taxPercent": 0, "validFrom": "2023-01-01"},
        {"taxID": 3, "taxPercent": 15.5, "validFrom": "2023-01-01"}
    ]
}"#;

fn main() -> Result<(), Box<dyn Error>> {
    let id = DeviceId::new(321)?;
    let device = Device {
        id,
        serial_no: "SN-1".to_owned(),
        activation_key: "12AXC178".to_owned(),
        config: CONFIG.to_owned(),
    };
    let fake = Arc::new(FakeFdms::new(id, None));
    let server = HttpsFdms::start(Arc::clone(&fake), device, &[&TLS13, &TLS12])?;
    print!("{}\n{}", server.address(), server.root());
    stdin().read_to_end(&mut Vec::new())?;
    let closed = fake
        .calls()
        .iter()
        .filter(|it| it.contains("Close"))
        .count();
    println!("receipts {} closes {closed}", fake.receipts().len());
    Ok(())
}
