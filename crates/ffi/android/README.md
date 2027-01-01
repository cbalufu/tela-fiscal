# Tela for Android

A Kotlin library that puts Tela inside an app. It issues fiscal receipts on the phone, with or without a connection, and sends them to ZIMRA in the background. It does what `tela serve` does on a computer, without a network port or a token.

**For ZIMRA's test system only.** One phone has done whole days with it there and renewed its certificate, and nobody has used it in a real app yet. It isn't published anywhere: build it, and add `tela/build/outputs/aar/tela-release.aar` to your app.

Not affiliated with or endorsed by ZIMRA.

## Use it

Call it from a background thread. Calls use the disk, and some wait for ZIMRA. On the main thread they throw.

```kotlin
// Once, for the whole process.
val tela = Tela.open(context)

// The first call is refused, and says who the device belongs to. Ask the user.
val device = NewDevice(deviceId, serialNo, modelName, modelVersion, activationKey)
val taxpayer = try {
    tela.register(device)
    null
} catch (refused: TelaException) {
    refused.taxpayer ?: throw refused
}
if (taxpayer != null) tela.register(device, taxpayer.tin)

tela.openDay(deviceId)

// Save the key with the sale before calling. Try again with the same one after any failure.
val receipt = tela.submit(
    deviceId,
    idempotencyKey = sale.id,
    NewReceipt(
        NewReceipt.Type.FISCAL_INVOICE,
        invoiceNo = "INV-1",
        currency = "USD",
        taxInclusive = true,
        lines = listOf(
            NewReceipt.Line("Bread", quantity = BigDecimal(2), taxId = 3, price = BigDecimal("1.25"), hsCode = "19053100"),
        ),
        payments = listOf(NewReceipt.Payment(NewReceipt.Payment.Type.CASH, BigDecimal("2.50"))),
    ),
)
// Print receipt.qrUrl as a QR code, with receipt.verificationCode under it.

// Null means that ZIMRA is still closing the day. Ask again a little later.
val closed = tela.closeDay(deviceId)
```

[`openapi.json`](../../service/openapi.json) says more about every field and refusal. The names are the same.

- **The app decides** prices, which tax applies, and when to open and close a day. Tela checks receipts and refuses a wrong one with the reason, in `TelaException.problems`.
- **Closing a day needs a connection.** Without one, the app can sell until the day reaches ZIMRA's limit, and then not until the day is closed. Show `status.waiting` and the time left, and never let anyone close the day in ZIMRA's portal while receipts are waiting. ZIMRA then refuses them.
- **Android stops apps that aren't used**, and then nothing is sent. Open Tela from a scheduled job, such as WorkManager, to send what is waiting.
- **A certificate lasts a limited time.** When `status.certificate.renewNow` is true and no day is open, call `renewCertificate`. Without a valid certificate, no receipts can be issued. If it is refused with `fdms_refused` and `fdmsStatus` 401, reset the device in ZIMRA's portal and register it again.
- **After `restart_needed`**, close Tela, open it again, and repeat the call with the same idempotency key.
- **Uninstalling the app or clearing its data deletes the device's key**, and any receipts that weren't sent. The device then has to be registered again. `status` says how many are waiting.
- **Registering a device ends its registration anywhere else.**

`Tela.openStandIn` talks to a stand-in on the phone's own `localhost` instead of ZIMRA, for an app's own tests. `day` and `test.sh` show how.

## Build and test it

Needs Linux, the Android SDK, NDK 28 or later, Gradle 9.6 or later, and Rust with the three Android targets in `build.sh`:

```
ANDROID_HOME=... ANDROID_NDK_LATEST_HOME=... ./build.sh
```

`./test.sh` then runs both test apps on a connected phone or an emulator, as CI does. The tests never contact ZIMRA.

- [`check`](check/README.md) signs one receipt, and compares its hash with a computer's.
- [`day`](day/README.md) runs whole days. In the tests that is against [`fake-fdms`](../../fake-fdms) on the computer, with the connection cut and the app stopped halfway. It is shrunk with R8, as released apps are. It also has a screen, for a day on ZIMRA's test system.

`./test.sh day` runs only that one.
