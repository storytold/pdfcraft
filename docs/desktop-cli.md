# Run the CLI from a desktop installation

The [desktop release](../README.md#downloads) includes `pdfcraft-cli`. Use the copy that
came with the app to keep scripts on the same version. You can run it from any working
directory, without installing Rust, changing `PATH` or setting up an agent.

Run the version check for your package below and compare the number with **Help › About**.
Replace `--version` with `tools` to list the available operations or with
`info "/absolute/path/to/file.pdf"` to inspect a file.

## Windows

In PowerShell, use the directory you chose in the MSI installer. The default for an
installation for your account is shown here.

```powershell
$cli = "$env:LOCALAPPDATA\Programs\ArtCraft\PdfCraft\pdfcraft-cli.exe"
& $cli --version
```

For an all-users installation, look in `ArtCraft\PdfCraft` under Program Files
(Program Files (x86) for a 32-bit installation on 64-bit Windows). For a custom
location or a portable ZIP, use the executable next to `pdfcraft.exe`, for example
`& 'D:\My Apps\PdfCraft\pdfcraft-cli.exe' --version`. Keep the portable folder together.

## macOS

After copying PdfCraft to Applications, run the signed CLI inside the installed app.
If you chose another folder, substitute the actual path to the app.

```sh
"/Applications/PdfCraft.app/Contents/MacOS/pdfcraft-cli" --version
```

## Linux and FreeBSD

| Package | Command |
|---|---|
| Linux DEB or RPM | `/usr/bin/pdfcraft-cli --version` |
| Linux or FreeBSD desktop tarball | `"/absolute/path/to/unpacked-folder/bin/pdfcraft-cli" --version` |
| Flatpak | `flatpak run --command=pdfcraft-cli ai.storyteller.pdfcraft --version` |

The Flatpak CLI runs inside the same sandbox as the app. The release manifest grants
access to Documents and Downloads. Local overrides can change that access. An MCP
root can narrow the folders the CLI uses, but cannot grant access outside the sandbox.
For a client that takes a command and arguments separately, use the absolute path
reported by `command -v flatpak` and put `run`, `--command=pdfcraft-cli` and
`ai.storyteller.pdfcraft` before the CLI arguments.

For an **AppImage**, run the executable image with `--appimage-extract` from a new,
empty directory you own. This creates `squashfs-root` in that directory.

```sh
"/absolute/path/to/PdfCraft.AppImage" --appimage-extract
"$PWD/squashfs-root/usr/bin/pdfcraft-cli" --version
```

## Updates and agent use

Keep the full executable path in scripts. After moving the app or unpacking an update,
check the path and version again. An AppImage update leaves an extracted copy untouched,
so extract the updated image in a fresh directory and point your script there.
When removing an installation, retire its path from scripts and clients. Separately
installed CLI downloads are independent.

Running a version check does not start a server. For optional agent use, see
[MCP setup](mcp.md#register). To check a package without registering a client,
use the [release check](releasing.md#check-the-desktop-cli).
