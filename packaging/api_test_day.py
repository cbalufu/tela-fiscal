"""Runs a whole fiscal day through Tela's local API, as a till would.

    python3 packaging/api_test_day.py --device <number> --start <the tela program>

For a device on ZIMRA's TEST system only. It starts `tela serve`, which asks for
the passphrase, and stops it at the end. Without --start, it uses a service that
is running already.

It opens a day, issues an ordinary sale, two sales by weight whose price times
quantity has to be rounded, and a credit note for one of them, and closes the
day. It stops at the first receipt that ZIMRA finds fault with. If something
else stops it, run it again: it carries on with the same day, and no receipt is
issued twice. It needs only Python's own library.
"""

import argparse
import json
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

# How long ZIMRA gets to answer about one receipt, or to close the day.
PATIENCE = 180


class Refused(Exception):
    def __init__(self, answer):
        super().__init__(f"{answer.get('code')}: {answer.get('message')}")
        self.code = answer.get("code")


class Api:
    def __init__(self, port, folder):
        self.base = f"http://127.0.0.1:{port}/v1"
        self.folder = folder
        # Without the proxy that some machines set for everything.
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def call(self, method, path, body=None, key=None):
        token = (self.folder / "api-token").read_text().strip()
        request = urllib.request.Request(self.base + path, method=method)
        request.add_header("Authorization", f"Bearer {token}")
        if key:
            request.add_header("Idempotency-Key", key)
        if body is not None:
            request.add_header("Content-Type", "application/json")
            request.data = json.dumps(body).encode()
        try:
            with self.opener.open(request, timeout=90) as answer:
                return json.load(answer)
        except urllib.error.HTTPError as error:
            raise Refused(json.load(error)) from None


def wait_until_ready(api, service):
    """Waits for the service, for as long as someone needs for the passphrase."""
    while True:
        if service and service.poll() is not None:
            sys.exit("tela serve stopped by itself. Its own message is above.")
        try:
            return api.call("GET", "/health")
        except (urllib.error.URLError, OSError) as error:
            if not service:
                sys.exit(f"No service answers at {api.base}: {error}")
            time.sleep(0.3)


def highest_tax(config, today):
    """The highest rate that this seller can charge today."""
    vat = "vatNumber" in config["seller"]
    usable = [
        (float(tax.get("taxPercent", 0)), tax["taxId"])
        for tax in config["taxes"]
        if tax["validFrom"] <= today <= tax.get("validTill", today)
        and (vat or float(tax.get("taxPercent", 0)) == 0)
    ]
    if not usable:
        sys.exit("ZIMRA lists no tax rate that this taxpayer can use today.")
    return max(usable)


def receipt(name, tax, price, quantity, total, original=None):
    body = {
        "currency": "USD",
        "taxInclusive": True,
        # Without the line's total, so that Tela works it out and rounds it. The
        # payment has to match, so a different rounding is refused.
        "lines": [{"name": name, "hsCode": "07020000", "price": price, "quantity": quantity, "taxId": tax}],
        "payments": [{"type": "Cash", "amount": total}],
    }
    if original is None:
        return {"type": "FiscalInvoice", **body}
    return {"type": "CreditNote", "originalReceiptGlobalNo": original, "reason": "Test of a return", **body}


def issue(api, place, day, name, body):
    """Issues one receipt, and waits for what ZIMRA says about it."""
    invoice_no = f"TELA-{place.rsplit('/', 1)[1]}-{day}-API-{name}"
    body = {"invoiceNo": invoice_no, **body}
    saved = api.call("POST", f"{place}/receipts", body, key=invoice_no)
    # A till that lost the answer asks again. It must get the same receipt.
    again = api.call("POST", f"{place}/receipts", body, key=invoice_no)
    if any(again[field] != saved[field] for field in ("receiptGlobalNo", "receiptHash", "qrUrl")):
        sys.exit("STOP: asking again with the same key gave a different receipt.")
    no = saved["receiptGlobalNo"]
    [line] = body["lines"]
    [tax] = saved["taxes"]
    print(f"Signed receipt {no}: {line['quantity']} x {line['price']} = {saved['total']}, "
          f"with {tax['taxAmount']} tax.\n  {saved['qrUrl']}")

    deadline = time.monotonic() + PATIENCE
    while saved["state"] in ("queued", "sending"):
        if time.monotonic() > deadline:
            problem = api.call("GET", f"{place}/status")["queue"].get("problem")
            sys.exit(f"ZIMRA hasn't answered about receipt {no} yet. It is saved. Run this again later. {problem or ''}")
        time.sleep(0.5)
        saved = api.call("GET", f"{place}/receipts/{no}")
    if saved["state"] != "accepted":
        problems = saved.get("fdms", {}).get("problems", [])
        marks = ", ".join(f"{it['color']} {it['rule']}" for it in problems)
        sys.exit(f"STOP: receipt {no} is {saved['state']} {marks}\n"
                 "Don't run this again yet. The day is still open, and Tela's folder has ZIMRA's full answer.")
    print(f"ZIMRA accepted receipt {no}.")
    return no


def close(api, place):
    print("Closing the day.")
    deadline = time.monotonic() + PATIENCE
    while time.monotonic() < deadline:
        try:
            answer = api.call("POST", f"{place}/days/current/close")
            if answer["state"] == "closed":
                return answer["fiscalDayNo"]
        except Refused as error:
            if error.code not in ("not_all_sent", "fdms_no_answer"):
                raise
        time.sleep(3)
    sys.exit("ZIMRA is still closing the day. Run this again in a while.")


def run(api, device):
    place = f"/devices/{device}"
    day = api.call("GET", f"{place}/status").get("day", {})
    if day.get("state") != "close_initiated":
        if day.get("state") in ("opened", "close_failed"):
            print(f"Carrying on with day {day['fiscalDayNo']}.")
        else:
            day = api.call("POST", f"{place}/days")
            print(f"Opened day {day['fiscalDayNo']}.")
        no = day["fiscalDayNo"]
        now = api.call("GET", f"{place}/status")["clock"]["now"]
        percent, tax = highest_tax(api.call("GET", f"{place}/config"), now[:10])
        print(f"Using tax {tax} ({percent}%).")

        # First what ZIMRA has accepted before, so that a fault further down has
        # one possible cause. None of these is exactly half a cent.
        issue(api, place, no, "PLAIN", receipt("Tomatoes, packet", tax, "1.10", "2", "2.20"))
        # 0.66267 goes down, and 4.44975 goes up.
        down = issue(api, place, no, "DOWN", receipt("Tomatoes, per kg", tax, "1.99", "0.333", "0.66"))
        issue(api, place, no, "UP", receipt("Tomatoes, per kg", tax, "3.49", "1.275", "4.45"))
        issue(api, place, no, "RETURN", receipt("Tomatoes, per kg", tax, "-1.99", "0.333", "-0.66", down))
    closed = close(api, place)
    last = api.call("GET", f"{place}/status").get("lastReceiptGlobalNo")
    print(f"ZIMRA closed day {closed}. The last receipt is {last}.\nThe whole day worked through the local API.")


def main():
    # Shown at once and in order, also when it goes to a file.
    sys.stdout.reconfigure(line_buffering=True)
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("--device", type=int, required=True)
    options.add_argument("--start", metavar="TELA", help="the tela program to start")
    options.add_argument("--folder", type=Path, default=Path("tela-data"))
    options.add_argument("--port", type=int, default=8437)
    options = options.parse_args()
    if not options.folder.is_dir():
        sys.exit(f"There is no folder {options.folder} here. Go to the folder that has it first.")
    api, service = Api(options.port, options.folder), None
    if options.start:
        service = subprocess.Popen(
            [options.start, "serve", "--port", str(options.port), "--folder", str(options.folder)]
        )
    try:
        health = wait_until_ready(api, service)
        if health["environment"] != "test":
            sys.exit("This only runs on ZIMRA's test system.")
        print(f"Tela {health['version']} answers.")
        run(api, options.device)
    except Refused as error:
        sys.exit(f"Tela refused: {error}")
    finally:
        if service:
            service.terminate()
            service.wait()


if __name__ == "__main__":
    main()
