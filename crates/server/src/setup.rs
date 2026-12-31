//! Steps that the command line and the API share.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tela_fiscal_engine::core::{DeviceId, ReceiptGlobalNo, Signer};
use tela_fiscal_engine::{
    Connection, Device, DeviceCertificate, Engine, EngineError, Fdms, FdmsRequest, LastNumbers,
    OpenedDay, Registration, Server,
};

pub(crate) fn key_file(folder: &Path, device: DeviceId) -> PathBuf {
    folder.join(format!("device-{device}.key"))
}

/// A device that is ready to work, and its way to FDMS.
pub(crate) struct Ready {
    pub(crate) device: Device,
    pub(crate) certificate: DeviceCertificate,
    pub(crate) connection: Connection,
}

/// Opens a device whose registration finished.
pub(crate) fn open(
    engine: &Engine,
    server: &Server,
    id: DeviceId,
    signer: Arc<dyn Signer>,
) -> Result<Ready, EngineError> {
    let (registration, certificate) = registered(engine, id)?;
    let connection =
        Connection::to_server(server, &registration, &certificate, Arc::clone(&signer))?;
    Ok(Ready {
        device: engine.device(id, signer)?,
        certificate,
        connection,
    })
}

/// What was saved when the device was registered.
pub(crate) fn registered(
    engine: &Engine,
    id: DeviceId,
) -> Result<(Registration, DeviceCertificate), EngineError> {
    engine
        .registration(id)?
        .zip(engine.certificate(id)?)
        .ok_or(EngineError::NotRegistered(id))
}

/// What was saved, with the model given now. ZIMRA can register a device under
/// another model later, but its certificate keeps the serial number.
pub(crate) fn with_model(saved: Registration, given: &Registration) -> Registration {
    Registration {
        model: given.model.clone(),
        ..saved
    }
}

/// Whether FDMS still takes this certificate. It only takes the latest one.
pub(crate) fn still_accepted(
    connection: &Connection,
    device: DeviceId,
) -> Result<bool, EngineError> {
    let probe = FdmsRequest {
        device,
        operation: "GetStatus",
        body: None,
    };
    let answer = connection.call(&probe).map_err(EngineError::NoAnswer)?;
    Ok(answer.status != 401)
}

/// Makes the first call with a new certificate, and gets the device ready. The
/// numbers are there if the device is new here, and are where it continues from:
/// FDMS's, or `last_used` if that is higher.
pub(crate) fn finish(
    engine: &Engine,
    server: &Server,
    registration: &Registration,
    certificate: DeviceCertificate,
    signer: Arc<dyn Signer>,
    last_used: Option<ReceiptGlobalNo>,
) -> Result<(Ready, Option<LastNumbers>), EngineError> {
    let connection =
        Connection::to_server(server, registration, &certificate, Arc::clone(&signer))?;
    let (device, last) = match engine.device(registration.device, Arc::clone(&signer)) {
        Err(EngineError::UnknownDevice(id)) => {
            let last = engine.add_device_from_fdms(id, &connection, last_used)?;
            (engine.device(id, signer)?, Some(last))
        }
        device => {
            let device = device?;
            // Too late to skip numbers, and not to be ignored in silence.
            if last_used > device.standing()?.last_global_no {
                return Err(EngineError::DeviceExists(registration.device));
            }
            (device, None)
        }
    };
    let ready = Ready {
        device,
        certificate,
        connection,
    };
    Ok((ready, last))
}

/// Opens a day with FDMS's latest config. During an outage the last one saved
/// has to do, because the shop must be able to open (§2.2). A server that is
/// too busy (408 and 429) is an outage too.
pub(crate) fn open_day(device: &Device, connection: &Connection) -> Result<OpenedDay, EngineError> {
    match device.refresh_config(connection) {
        Ok(_) | Err(EngineError::NoAnswer(_)) => {}
        Err(EngineError::FdmsRefused {
            status: 408 | 429 | 500..,
            ..
        }) => {}
        Err(error) => return Err(error),
    }
    device.check_clock(connection);
    device.open_day()
}
