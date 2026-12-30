"""Scan release archives, and the program inside each, with VirusTotal.

Usage: vtscan.py REPORT.md ARCHIVE...

Writes a Markdown table of the results to REPORT.md. Exit code 0 means no
engine flagged any file, 2 means at least one did, 1 means the scan did not
finish. The API key comes from VT_API_KEY. Uploaded files are shared with
antivirus vendors, so this is for public release files only.
"""

import hashlib
import json
import os
import sys
import tarfile
import time
import urllib.error
import urllib.request
import uuid
import zipfile

API = "https://www.virustotal.com/api/v3"
# The free API allows 4 requests a minute.
SPACING = 16
# Larger files need a one-off upload address.
DIRECT_LIMIT = 32 * 1024 * 1024
DEADLINE = 45 * 60
PROGRAMS = ("pkgscout", "pkgscout.exe")

_last_request = 0.0


def request(url, data=None, content_type=None):
    """One API call, paced, retried when over the rate limit or on 5xx."""
    global _last_request
    headers = {"x-apikey": os.environ["VT_API_KEY"], "Accept": "application/json"}
    if content_type:
        headers["Content-Type"] = content_type
    for attempt in range(5):
        time.sleep(max(0.0, _last_request + SPACING - time.monotonic()))
        _last_request = time.monotonic()
        try:
            call = urllib.request.Request(url, data=data, headers=headers)
            with urllib.request.urlopen(call, timeout=300) as response:
                return json.load(response)
        except urllib.error.HTTPError as error:
            if error.code != 429 and error.code < 500:
                raise SystemExit(f"VirusTotal answered HTTP {error.code} for {url}")
        except urllib.error.URLError as error:
            print(f"request failed: {error.reason}", file=sys.stderr)
        time.sleep(30 * (attempt + 1))
    raise SystemExit(f"VirusTotal did not answer for {url}")


def program_in(archive):
    """The name and bytes of the program inside a release archive."""
    if archive.endswith(".zip"):
        with zipfile.ZipFile(archive) as files:
            for name in files.namelist():
                if name in PROGRAMS:
                    return name, files.read(name)
    else:
        with tarfile.open(archive) as files:
            for member in files:
                if member.name in PROGRAMS and member.isfile():
                    return member.name, files.extractfile(member).read()
    raise SystemExit(f"no program found in {archive}")


def upload(name, content):
    """Send one file for scanning and return the analysis identifier."""
    url = f"{API}/files"
    if len(content) > DIRECT_LIMIT:
        url = request(f"{API}/files/upload_url")["data"]
        if not url.startswith("https://www.virustotal.com/"):
            raise SystemExit("unexpected upload address")
    boundary = uuid.uuid4().hex
    body = (
        f"--{boundary}\r\n"
        f'Content-Disposition: form-data; name="file"; filename="{name}"\r\n'
        "Content-Type: application/octet-stream\r\n\r\n"
    ).encode() + content + f"\r\n--{boundary}--\r\n".encode()
    answer = request(url, body, f"multipart/form-data; boundary={boundary}")
    return answer["data"]["id"]


def scan(files):
    """Upload `(label, name, bytes)` files; return `(label, sha256, stats)`."""
    waiting = {}
    hashes = {}
    for label, name, content in files:
        hashes[label] = hashlib.sha256(content).hexdigest()
        waiting[label] = upload(name, content)
        print(f"uploaded {label}")
    results = {}
    end = time.monotonic() + DEADLINE
    while waiting:
        if time.monotonic() > end:
            raise SystemExit(f"no result in time for: {', '.join(waiting)}")
        for label, analysis in list(waiting.items()):
            answer = request(f"{API}/analyses/{analysis}")["data"]["attributes"]
            if answer["status"] == "completed":
                results[label] = answer["stats"]
                del waiting[label]
                print(f"scanned {label}")
    return [(label, hashes[label], results[label]) for label, _, _ in files]


def report(results):
    """The Markdown table and the number of flagged files."""
    lines = [
        "## VirusTotal",
        "",
        "| File | Detections | Report |",
        "|---|---|---|",
    ]
    flagged = 0
    for label, sha256, stats in results:
        hits = stats.get("malicious", 0) + stats.get("suspicious", 0)
        engines = hits + stats.get("undetected", 0) + stats.get("harmless", 0)
        flagged += hits > 0
        link = f"https://www.virustotal.com/gui/file/{sha256}"
        lines.append(f"| {label} | {hits} of {engines} | [report]({link}) |")
    return "\n".join(lines) + "\n", flagged


def main(arguments):
    if len(arguments) < 2:
        raise SystemExit(__doc__)
    if not os.environ.get("VT_API_KEY"):
        raise SystemExit("VT_API_KEY is not set")
    output, archives = arguments[0], arguments[1:]
    files = []
    for archive in archives:
        base = os.path.basename(archive)
        with open(archive, "rb") as handle:
            files.append((base, base, handle.read()))
        name, content = program_in(archive)
        files.append((f"{name} in {base}", name, content))
    table, flagged = report(scan(files))
    with open(output, "w", encoding="utf-8") as handle:
        handle.write(table)
    print(table)
    return 2 if flagged else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
