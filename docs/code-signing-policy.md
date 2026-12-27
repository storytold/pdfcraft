# BDF code signing policy

BDF is not code-signed. The SignPath application was not approved.

The portable updater checks a separate signature on the update information and verifies
the downloaded package against it. This does not give the Windows programs a publisher signature.

## Review and packaging

Contributors propose changes through pull requests. [b-tec](https://github.com/btecme)
reviews and merges changes after CI passes. The public Windows workflow builds and tests
the portable ZIP and MSI. Only b-tec can approve a release.

Download BDF from [GitHub Releases](https://github.com/btecme/bdf/releases).
The portable ZIP and its update information are listed in `SHA256SUMS.txt`.

## Privacy policy

BDF opens and edits PDF files on the computer it runs on. It does not collect or send documents, file names, usage data or telemetry.

The only connection BDF makes to another system is the update check, which is on by default and can be switched off in Preferences. It fetches one public file (`bdf-update.json`) from the project's GitHub releases page, and, when the person asks for the update, downloads the release package from the same place. Nothing about the person or their documents is sent apart from what any web request to GitHub carries (the IP address and the standard request headers). GitHub's own privacy statement applies to that connection. A downloaded update is installed only if its signature, made with the project's update key, and its checksums verify.

BDF installs and updates for the current Windows account only and needs no administrator rights.

## Reporting a problem

Report concerns about a download to <hello@b-tec.org>.

## Revision history

* 2026-12-27: clarified current signing status.
* 2026-11-11: first version, for the SignPath Foundation application.
