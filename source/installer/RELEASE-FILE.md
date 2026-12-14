# Liveleek release file (format 1)

Setup ("Install Liveleek.exe", 2.0 and later) checks GitHub's latest release of
`vashle-da-best/liveleek` when it opens. If GitHub cannot be reached, for example because it is
offline, taken down or compromised, the player can choose **Use a release file…** on the Welcome
step and load a `liveleek-release.json` that the developer published somewhere else.

A release file is **signed**. Setup uses it only if its signature checks against one of the
public keys built into Setup (`release-keys.txt`). Without the developer's private key, nobody
can make a release file Setup accepts, so a fake one pointing at a malicious download is refused.
For keys and signing, and for forks, see [SIGNING.md](SIGNING.md).

The layout is fixed. Setups already out in the world read only this format, so add fields freely
but never rename or remove one. A breaking change needs `"format": 2` and a new Setup.

```json
{
  "format": 1,
  "key": "3f2a…  (16 hex digits: which trusted key signed it)",
  "release": "{\"product\":\"Liveleek\",\"version\":\"1.3.23.wallaby\",…}",
  "signature": "base64 (ECDSA P-256 over SHA-256, r||s, 64 bytes)"
}
```

`release` is a **string** that holds the release's JSON. The signature covers that string's exact
UTF-8 bytes, so nothing has to re-encode JSON the same way to check it. Inside it:

| Field | Rule |
|---|---|
| `product` | `"Liveleek"`. |
| `version` | Starts with numbers (`1.3.23.wallaby`). Shown to the player. |
| `notes`, `published` | Optional. `published` is shown beside the signer. |
| `full.name` | A plain file name ending `.zip`, with no folders. |
| `full.size` | The zip's exact size in bytes. A download of any other size is refused. |
| `full.sha256` | The zip's SHA-256. A download with any other hash is refused, and nothing is installed. |
| `full.urls` | One or more `https://` addresses, tried in order until one serves the right file. |

Unknown fields are ignored. `release.example.json` shows the inner release. The zip must be a FULL
zip with `Liveleek\Liveleek.exe` and `Liveleek\bin\larp.exe` at its root; Setup unpacks only the
`Liveleek\` folder.

## Making one

```powershell
.\Make-ReleaseFile.ps1 -FullZip .\Liveleek-Windows-x64-1.3.23.wallaby-FULL.zip -Key D:\keys\liveleek-release.key -Url https://mirror-one/x-FULL.zip, https://mirror-two/x-FULL.zip
```

The script takes the size and SHA-256 from the zip, signs the release with your key through
Setup, and reads the result back with Setup's own checks. Upload the zip to the mirrors, then post
`liveleek-release.json` where players will find it. Changing any character of it afterwards
breaks the signature.

## What it protects and what it does not

- **Protects against** a fake or edited release file (different mirrors, a different hash, a
  different version), a broken or tampered mirror upload, and a file signed by anyone else.
- **Does not protect against** a stolen private key. Anyone holding it can sign. Keep it offline
  (SIGNING.md).
- **Does not stop** an *old* genuine release file being passed around again. It is still signed,
  so Setup accepts it. Setup shows its version and publish date, and replaces a newer install
  only with a warning on the Folders step.
- **The GitHub path is separate.** It trusts GitHub's release and digest, as before. Signing
  GitHub releases too, so that a hijacked GitHub account could not ship a bad release, is a
  possible later step.
