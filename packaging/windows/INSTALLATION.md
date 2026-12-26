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

## Deploying as LocalSystem

When a management agent runs Windows Installer as LocalSystem, the current account
is SYSTEM. For a machine-wide install or update, use the MSI for the target architecture
and pass `ALLUSERS=1` explicitly. For example, with the x64 MSI in the working folder:

```powershell
msiexec.exe /i "pdfcraft-0.23.2-windows-x64.msi" /qn /norestart ALLUSERS=1
```

Check the machine registration under `HKLM\Software\Microsoft\Windows\CurrentVersion\App Paths\pdfcraft.exe`
in the matching registry view. Verify that the path points to the installed executable
and that a signed-in user can launch it from the Start menu. An exit code of zero alone
can also mean a successful installation into the SYSTEM profile.

If you find a per-user copy under the SYSTEM profile, repeating the same install with
`ALLUSERS=1` can just reconfigure that copy. Confirm the installed version and scope
in your deployment inventory. Remove that per-user installation in the same SYSTEM
context using its own uninstall command before deploying the machine-wide copy.
Do not reuse a product code from a different release.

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
