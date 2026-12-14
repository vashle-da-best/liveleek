# Signing release files

Setup trusts a release file only if it is signed by a key listed in `release-keys.txt`, which is
built into `Install Liveleek.exe`. This page covers making a key, signing, replacing keys, and
what a fork of Liveleek changes to sign its own releases.

The signature is ECDSA on the P-256 curve over SHA-256. .NET Framework 4.7 and later has it built
in, so Setup needs no extra library, and the same code both signs and checks.

## 1. Make a key (once)

Do this on a PC you trust, into a folder that is **not** in this repository and not in a synced
folder (OneDrive, Dropbox, Google Drive):

```powershell
& ".\dist\Install Liveleek.exe" --new-release-key D:\keys\liveleek-release.key "Liveleek developer 2026"
```

Setup has no console, so it writes files and an exit code:

| File | What it is | Where it goes |
|---|---|---|
| `liveleek-release.key` | The **private key**. Anyone with it can sign releases every Setup trusts. | An offline place, plus a backup (a USB stick in a drawer, a password manager's secure file). Never GitHub, Discord or a mirror. |
| `liveleek-release.key.pub.txt` | One line: `P-256 <public key> <name>`. | Paste it into `installer/release-keys.txt`. It is public, so committing it is fine. |

Setup never overwrites an existing key file. If something fails, the reason is in
`<key file>.error.txt`.

## 2. Build Setup with it

Add the `.pub.txt` line to `release-keys.txt`, then run `Build.ps1`. The self-test lists the
trusted keys by name and id. A Setup with no keys refuses every release file and says why.
Publish that Setup as the release asset: from then on, it accepts your release files.

## 3. Sign a release file

```powershell
.\Make-ReleaseFile.ps1 -FullZip <FULL zip> -Key D:\keys\liveleek-release.key -Url https://mirror/x-FULL.zip
```

Or sign a release JSON you wrote yourself (the inner layout in `release.example.json`):

```powershell
Start-Process ".\dist\Install Liveleek.exe" -ArgumentList '--sign-release','"D:\keys\liveleek-release.key"','"release.json"','"liveleek-release.json"' -Wait
```

Signing checks the release first with the same rules Setup uses (https mirrors, 64-digit hash,
size, plain file name). It then reads the signed file back and verifies the signature.

## 4. Replacing a key

- **Planned replacement** (a new PC, a yearly change): make a new key and add its line to
  `release-keys.txt` *beside* the old one. Ship that Setup. Sign with the new key once players
  have the new Setup, and remove the old line some releases later.
- **Lost key:** Setups already downloaded cannot learn a new key by themselves. Ship a new Setup
  with a new key, through GitHub or wherever players get it. Keep the backup so this never happens.
- **Stolen key:** remove its line, add a new key, ship the new Setup, and tell players to
  re-download Setup. Older Setups keep trusting the stolen key, because a key built into an exe
  cannot be revoked remotely. Keeping the private key offline is the real protection.

## For forks

A fork that publishes its own builds should sign with **its own** key. It must not reuse this
project's key, and it cannot: the key is not in the repository. A fork changes two things in
`installer/`:

1. **`release-keys.txt`:** delete this project's line(s) and add the fork's public key (step 1).
   Otherwise the fork's Setup accepts this project's release files and refuses its own.
2. **`Releases.Repository`** in `Release.cs`: the fork's `owner/repo`, so the GitHub check finds
   the fork's releases.

Then build, and ship the fork's Setup with the fork's releases. Release files signed by the
original project are refused by the fork's Setup, and the reverse, with a message saying the file
is "signed with a key this Setup does not trust … or from a fork of Liveleek". That is intended:
players of each project only install what that project signed.

A fork may also trust both keys (two lines) if it deliberately wants to accept the original
project's releases. That is a choice to make knowingly, because it lets the original project's
key install into the fork's players' games.

## Checking a release file by hand

```powershell
Start-Process ".\dist\Install Liveleek.exe" -ArgumentList '--check-release-file','"liveleek-release.json"','"check.txt"' -Wait
Get-Content check.txt
```

That checks the file exactly as players' Setups do, against the keys built into that Setup only,
and downloads nothing. Or load it in Setup with **Use a release file…**. Setup checks the signature before it shows
anything, then shows the signer's name, the publish date, the version and the download hosts.
Nothing is downloaded until the player says yes, and nothing is installed unless the download
matches the signed SHA-256.
