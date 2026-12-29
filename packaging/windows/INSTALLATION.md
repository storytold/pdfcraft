# Windows installation policy checks

New installations default to the current account under `Programs\ArtCraft\<App>`.
The first setup page offers installation for everyone. Scope is selected before duplicate
checks and directory costing. An update uses the existing context's remembered exact folder;
`INSTALLFOLDER` supplied explicitly is never replaced. It is a secure MSI property so the
chosen folder reaches the elevated installer. Silent machine updates pass `ALLUSERS=1`.
A cross-context copy is refused; changing context means uninstalling the old copy first.

App registration follows the selected context. Existing optional shortcuts and file-handler
choices stay app-owned. No new cleanup operation or model/settings migration is introduced.
Packaged resources remain package-owned; separately downloaded shared models are not caches
and are outside this installer's ownership.

## Exit code 1603

Windows Installer uses 1603 for many failures. If the command that downloaded PdfCraft
printed a path to an MSI log, open that log first. A download log alone may only repeat
the exit code.

To capture a fresh log, save your work and quit PdfCraft. Get the signed MSI for your
architecture from [PdfCraft releases](https://github.com/storytold/pdfcraft/releases).
Choose the exact version the failed update was trying to install, including the release
candidate number if it had one. An older installer may report a downgrade instead.
Open Command Prompt in its folder and replace `setup.msi` with the downloaded filename.
This retries the installation with the dialogs visible. Use the same account and installation
scope as the existing copy. For a managed installation, ask your administrator to retry it.

```cmd
msiexec /i "setup.msi" /L*V "%TEMP%\PdfCraft-update.log"
```

If setup fails again, open `%TEMP%\PdfCraft-update.log` in a text editor. In an English
log, search for the first `Return value 3` and read the lines just above it. Look for an
error message and the action that failed before rollback started.

- **Already installed for your account** — run setup as that user and choose **Only for me**.
- **Already installed for everyone** — choose **Everyone on this computer** and approve
  elevation if prompted.
- For another error, record the failed action, error number, installed and target versions,
  and which command started the update. Remove account names and private paths before
  sharing an excerpt. Keep the full log private and delete it when you finish troubleshooting.

## Repeatable metadata tests

On Windows with WiX 5.0.2 and its matching UI/Util extensions:

```powershell
./packaging/windows/test-install-policy.ps1 -OutputDirectory ./target/install-policy-tests
```

The script builds x64, x86 and arm64 packages with deliberately non-executable payloads. It
uses the actual package source and compiled database. A safe Windows Installer session checks
24 scope/registration/maintenance cases, remembered and explicit custom folders, sequencing,
upgrade identity and the original registration inventory recorded in `install-policy.json`.
The release packaging script runs the compiled checker before signing. Packaging CI runs the
small fixture builds without compiling the Rust application.

Never install or distribute the `NOT-INSTALLABLE.msi` fixtures as an app. Passing these checks
does not prove real installation, elevation, legacy-version upgrades, registry writes, optional
shortcut/menu behaviour, cancellation, rollback or uninstall. Those still require the real
payload in an authorised clean Windows test environment. Cross-architecture metadata is not
execution evidence on those architectures. Existing open installer/association PRs must be
reconciled before publication. Nothing here changes macOS/Linux native packaging conventions.
