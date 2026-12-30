//! Published receipts must hash to the published values.

#![allow(clippy::arithmetic_side_effects)]
use std::error::Error;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use tela_fiscal_core::*;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Tax {
    tax_id: u32,
    tax_code: Option<String>,
    tax_percent: Option<String>,
    tax_amount: String,
    sales_amount_with_tax: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    device_id: u32,
    receipt_type: String,
    receipt_currency: String,
    receipt_global_no: u32,
    receipt_date: String,
    receipt_total: String,
    receipt_taxes: Vec<Tax>,
    previous_receipt_hash: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Qr {
    qr_url: String,
    device_signature: String,
    result: String,
    verification_code: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReceiptVector {
    id: String,
    source: String,
    receipt: Receipt,
    signing_string: String,
    hash: String,
    qr: Option<Qr>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FdmsVector {
    id: String,
    source: String,
    device_signature: String,
    receipt_id: i64,
    server_date: String,
    hash: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Vectors {
    receipts: Vec<ReceiptVector>,
    fdms_receipt_signatures: Vec<FdmsVector>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FaultySample {
    id: String,
    fault: String,
    receipt: Receipt,
    hashed_string: String,
    published_hash: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FaultySamples {
    #[serde(rename = "warning")]
    _warning: String,
    receipts: Vec<FaultySample>,
}

fn fields(receipt: &Receipt) -> Result<ReceiptFields> {
    let taxes = receipt
        .receipt_taxes
        .iter()
        .map(|tax| {
            Ok(ReceiptTax {
                tax_id: TaxId::new(tax.tax_id)?,
                tax_code: tax.tax_code.as_deref().map(str::parse).transpose()?,
                tax_percent: tax.tax_percent.as_deref().map(str::parse).transpose()?,
                tax_amount: tax.tax_amount.parse()?,
                sales_amount_with_tax: tax.sales_amount_with_tax.parse()?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ReceiptFields {
        device_id: DeviceId::new(receipt.device_id)?,
        receipt_type: match receipt.receipt_type.as_str() {
            "FiscalInvoice" => ReceiptType::FiscalInvoice,
            "CreditNote" => ReceiptType::CreditNote,
            "DebitNote" => ReceiptType::DebitNote,
            other => return Err(format!("unknown receipt type {other}").into()),
        },
        currency: receipt.receipt_currency.parse()?,
        global_no: ReceiptGlobalNo::new(receipt.receipt_global_no)?,
        date: receipt.receipt_date.parse()?,
        total: receipt.receipt_total.parse()?,
        taxes: ReceiptTaxes::new(taxes)?,
        previous: match &receipt.previous_receipt_hash {
            Some(hash) => ChainLink::After(hash.parse()?),
            None => ChainLink::FirstOfDay,
        },
    })
}

fn vectors() -> Result<Vectors> {
    Ok(serde_json::from_str(include_str!(
        "../../../vectors/receipts.json"
    ))?)
}

#[test]
fn receipts_match_their_published_hashes() -> Result {
    let vectors = vectors()?;
    assert!(vectors.receipts.len() >= 2);
    for vector in vectors.receipts {
        let fields = fields(&vector.receipt)?;
        assert!(!vector.source.is_empty(), "{} has no source", vector.id);
        assert_eq!(
            fields.signing_string(),
            vector.signing_string,
            "{}",
            vector.id
        );
        assert_eq!(fields.hash().to_string(), vector.hash, "{}", vector.id);
    }
    Ok(())
}

#[test]
fn qr_data_matches_a_published_receipt() -> Result {
    let mut checked = 0;
    for vector in vectors()?.receipts {
        let Some(qr) = vector.qr else { continue };
        let fields = fields(&vector.receipt)?;
        let code = VerificationCode::of(&qr.device_signature.parse()?);
        assert_eq!(code.to_string(), qr.verification_code);
        for base in [qr.qr_url.clone(), format!("{}/", qr.qr_url)] {
            let url = receipt_qr_url(&base, fields.device_id, fields.date, fields.global_no, code);
            assert_eq!(url, qr.result);
        }
        checked += 1;
    }
    assert_eq!(checked, 1);
    Ok(())
}

#[test]
fn fdms_receipt_signature_hash_matches_the_spec() -> Result {
    let vectors = vectors()?.fdms_receipt_signatures;
    assert!(!vectors.is_empty());
    for vector in vectors {
        assert!(!vector.source.is_empty(), "{} has no source", vector.id);
        let acknowledgement = FdmsReceiptAcknowledgement {
            device_signature: vector.device_signature.parse()?,
            receipt_id: vector.receipt_id,
            server_date: vector.server_date.parse()?,
        };
        assert_eq!(
            acknowledgement.hash().to_string(),
            vector.hash,
            "{}",
            vector.id
        );
    }
    Ok(())
}

/// Proves that these samples are wrong, so nobody "fixes" the code to match.
#[test]
fn faulty_zimra_samples_do_not_follow_the_rules() -> Result {
    let samples: FaultySamples = serde_json::from_str(include_str!(
        "../../../vectors/zimra-samples-with-errors.json"
    ))?;
    assert_eq!(samples.receipts.len(), 5);
    for sample in samples.receipts {
        let digest: [u8; 32] = Sha256::digest(sample.hashed_string.as_bytes()).into();
        let published: FiscalHash = sample.published_hash.parse()?;
        assert_eq!(
            &digest,
            published.as_bytes(),
            "{}: {}",
            sample.id,
            sample.fault
        );

        let ours = fields(&sample.receipt)?;
        assert_ne!(ours.hash(), published, "{}", sample.id);
        // The hashed text holds a stray space, which no signing string has.
        assert!(sample.hashed_string.contains(' '), "{}", sample.id);
        assert!(!ours.signing_string().contains(' '), "{}", sample.id);
        if sample.id != "fiscal-invoice-2" {
            assert_eq!(sample.hashed_string.replace(' ', ""), ours.signing_string());
        }
    }
    Ok(())
}
