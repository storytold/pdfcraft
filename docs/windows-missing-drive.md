# Reinstalling after a drive goes missing

Removing a USB drive leaves a Windows Installer registration behind if you installed
PdfCraft on that drive with the MSI. An upgrade can then try to reuse the missing folder.
The [portable ZIP](../README.md#windows) runs directly from its folder and creates no
Windows Installer entry.

## Check which copy Windows knows about

Sign in with the account you used to install PdfCraft. On Windows 11, open **Settings ›
Apps › Installed apps** and look for **PdfCraft**.

- **PdfCraft appears in Installed apps.** Close PdfCraft and try **… › Uninstall**.
  If you still have the original drive, reconnect it first. If Windows asks for the
  original installer, use the matching version and architecture from the
  [release archive](https://github.com/storytold/pdfcraft/releases).
- **Only the ArtCraft Launcher lists PdfCraft.** Check **Control Panel › Programs ›
  Programs and Features** as well. If neither list contains PdfCraft, try the
  [standalone Windows installer](../README.md#windows) for your processor. If it succeeds
  but the Launcher still shows the old location, report that difference to Launcher support.
- **You unpacked the portable ZIP.** Extract a fresh copy to a folder you can keep.
  If you registered the old copy as a PDF handler, follow the undo steps in
  [portable.txt](../packaging/windows/portable.txt) before registering the new location.
  A new copy cannot recover documents or settings stored only on the lost drive.

## If Windows cannot uninstall the old copy

Record the exact error and any drive letter it names. To check the folder the installer
remembers, run these read-only commands in Command Prompt. A missing value is normal
for an installation scope or registry view you did not use.

```bat
reg query "HKCU\Software\PdfCraft" /v InstallDir
reg query "HKLM\Software\PdfCraft" /v InstallDir /reg:64
reg query "HKLM\Software\PdfCraft" /v InstallDir /reg:32
```

A path on the missing drive explains why setup may suggest it again. Deleting the
folder setting leaves Windows Installer’s registration in place. Avoid editing the
registry or assigning the old drive letter to a drive with unrelated files.

Open **Get Help** in Windows and search for *uninstall a program*. If offered the
**Program Install and Uninstall** troubleshooter, select **Uninstalling** and choose
**PdfCraft**. If it cannot identify the product, give Windows support or your
administrator the app version, installation scope and error. Remove personal folder
names before sharing any output.

Once removal succeeds, install PdfCraft on a local drive. Use the same account for
a per-user install. An all-users install needs administrator approval. For a copy you
plan to carry between computers, choose the portable ZIP.
