# Install, verify and uninstall

> TEST ONLY. Private developer Simnet. No real value. Do not publish or redistribute this package.

## Requirements

* Windows 10 or 11, 64-bit. About 2 GB free disk for chain data after a long run.
* Nothing else. The scripts use the Windows PowerShell 5.1 that ships with Windows
  (PowerShell 7 works too). Python is only needed for the optional engineering acceptance driver
  `mvp_acceptance.py`.
* Free local TCP ports 18850, 19110-19111, 19210-19212, 19310-19312 on 127.0.0.1.

## 1. Check the download

The package arrives as `kascade-simnet-devtest-<rc>-windows-x64.zip` with a `.sha256` file next to it.
In PowerShell, in the download folder:

```powershell
Get-FileHash .\kascade-simnet-devtest-*-windows-x64.zip -Algorithm SHA256
Get-Content  .\kascade-simnet-devtest-*-windows-x64.zip.sha256
```

The two hex strings must be identical. If they are not, delete the zip and do not run anything from it.

## 2. Unpack

Extract to a short path you own, e.g. `C:\kascade-simnet\`. Avoid `Program Files` (needs admin
rights) and synced folders such as OneDrive (chain databases are written constantly).

Windows marks downloaded files as blocked. Unblock them once:

```powershell
cd C:\kascade-simnet\kascade-simnet-devtest
Get-ChildItem -Recurse | Unblock-File
```

## 3. Verify the unpacked files

```powershell
.\kascade.cmd verify
```

This checks each file against `SHA256SUMS` and asks `kaspad.exe` to print its effective network
profile, refusing to continue unless it is: network `simnet`, 200 ms target block time (5 BPS),
native proof of work, transparent (non-shielded) coinbase, DNS seeding off, unsafe RPC off.

`BUILD-PROVENANCE.txt` records the exact source commit, `Cargo.lock` digest, compiler versions
and how the binaries were built, so the package can be rebuilt and compared.

## SmartScreen and antivirus

The executables are unsigned developer builds. SmartScreen may say "Windows protected your PC":
choose *More info* then *Run anyway* only if `verify` passed. Antivirus products sometimes flag
unsigned CPU miners (`kascade-miner.exe`); this miner only talks to your local node on 127.0.0.1.

## Uninstall

```powershell
.\kascade.cmd stop
```

then delete the folder. Nothing is installed elsewhere: no services, registry entries or
scheduled tasks. All state is in the package's `data\` folder.
