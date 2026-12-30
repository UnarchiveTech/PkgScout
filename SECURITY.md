# Security Policy

## Supported versions

Only the latest release of PkgScout receives security fixes.

| Version | Supported |
| ------- | --------- |
| 0.1.x   | Yes       |

## Reporting a vulnerability

Please do not open a public issue for a security problem.

Report it privately with GitHub's
[private vulnerability reporting](https://github.com/UnarchiveTech/PkgScout/security/advisories/new)
on this repository. Include the command you ran, the input that triggers the
problem (a crafted installer, URL or manifest) and what you saw.

You can expect an answer within a few days. Fixes are released as a new
version and described in `CHANGELOG.md`.

## What PkgScout does to stay safe

- Installers and URLs from the internet are treated as untrusted: downloads
  go through a resolver that refuses internal addresses, redirects to internal
  hosts are refused, and archive and header sizes are capped by
  `download.max_download_mb`.
- The GitHub token comes from the environment or the operating system
  credential store, is never written to the settings file, and is never
  logged.
- Nothing submits a pull request on its own: scheduled runs produce files,
  and a person runs `apply --yes`.
- Release binaries carry build provenance attestations that you can check
  with `gh attestation verify`.
