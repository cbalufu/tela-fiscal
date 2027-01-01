# Tela test day

An app that runs a whole fiscal day from a phone, on **ZIMRA's test system only**. It uses the Kotlin library the way a till would: it registers the phone as a device, opens a day, sells, refunds, and closes the day. One of the sales is made in airplane mode.

Registering needs a one-time activation key for a device on ZIMRA's test system. **It ends that device's registration on any other phone or computer.**

## Run it

1. Install the app, and open **Tela test day** with the phone online.
2. Fill in the device as ZIMRA has it, and type the activation key. If other software used the device, give the last receipt number it issued.
3. Tap **Register this phone**. It shows who the device belongs to. If that is right, tap **Register**.
4. Tap **Run the test day**, and follow what it says. After the first receipt it asks for airplane mode, and later for the connection again.
5. It ends with **PASSED** and the day's number. **Copy result** copies everything it said. That never includes the activation key, but it does have the device number and links to the receipts.

If it stops because ZIMRA didn't answer, run it again later. It carries on with the same day and repeats nothing. If it says **STOP**, leave it as it is: ZIMRA found something wrong, and that has to be looked at first.

## Try a long outage

This shows whether ZIMRA takes receipts that are hours late.

1. With the phone online, tap **Start a long outage**. It opens a day, makes one sale, and asks for airplane mode.
2. It signs ten receipts without a connection. When it says so, turn the connection back on and use the phone as usual. The app sends nothing until you come back, so for ZIMRA the outage goes on.
3. Come back after the time it shows, which is three hours later, and on the same day. Tap **Finish the long outage** with the phone online. It sends everything, sells once more and closes the day.

It ends with **PASSED**. If it stops because ZIMRA didn't answer, tap the same button again. Don't close the day in ZIMRA's portal meanwhile, because ZIMRA then refuses the receipts that wait.

## Renew the certificate

**Renew the certificate, then run a day** gets a new certificate from ZIMRA, and then runs a day with it, all online. It does this only after you tap **Renew** in the box that follows, and only when no day is open.

- **If ZIMRA doesn't answer**, tap the button again. If ZIMRA still takes the old certificate, it simply renews.
- **If ZIMRA no longer takes it**, the app says so and shows the form again. Choose Reset Device Activation in ZIMRA's portal, then register the phone again with a new activation key. Its key and records stay.
- **If it renewed but the day stopped** because of the connection, use **Run the test day** to carry on.

**Don't uninstall the app** while the device is still needed. That deletes the device's key, and it then has to be registered again.

## Without ZIMRA

[`test.sh`](../test.sh) runs the same day in an emulator against `fake-fdms`, as CI does.
