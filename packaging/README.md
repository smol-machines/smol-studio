# Build the Apple Silicon app

In GitHub, open **Actions → Build Apple Silicon preview → Run workflow**. Download the DMG under **Releases**, open it, and drag **Smol Studio** to **Applications**. The same app is also available as a ZIP. Each download has a SHA-256 checksum. Anyone with read access to the private repo can download it. These builds use an ad hoc signature. On a personal Mac, testers who trust the build can use **System Settings → Privacy & Security → Open Anyway** after the first launch attempt.

Studio bundles Smol CLI and smolvm v1.40.5 from their upstream releases and verifies their [pinned checksums](macos-arm64-inputs.sha256). A Studio version tag matching Cargo.toml attaches the DMG, ZIP, and their checksums to a draft prerelease.

The Apple Silicon and Linux packages include the [Docker engine image](container-engine-image.txt) for their architecture so new container workspaces can start offline. The packager downloads the image by digest and checks the archive checksum. Workload images can be pulled, built, or loaded separately.

## Sign and notarize

The workflow signs with a Developer ID and has Apple notarize the disk image when the repository has these secrets: `APPLE_CERTIFICATE_P12` (the Developer ID Application certificate and key, base64), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_TEAM_ID`, and `APPLE_APP_PASSWORD` (an app-specific password). It then publishes only the notarized DMG, its checksum, and `release.json`. Without the secrets it publishes the ad hoc preview.

To do the same on a Mac that has the certificate in its keychain, save the notary credentials once with `xcrun notarytool store-credentials studio-notary`, then:

```sh
python3 packaging/release_macos.py --app "path/to/Smol Studio.app" --output signed \
  --identity CERTIFICATE_SHA1 --team TEAM_ID --keychain-profile studio-notary
```

Apple can take hours over a team's first submission. If the wait ends first, nothing is lost: run the command again with `--resume` and the staging directory it printed, and it waits for the same submission without uploading again.

## Build locally with the release inputs

In Bash, from a Studio checkout on Apple Silicon, use Rust 1.95+, Xcode Command Line Tools, GitHub CLI, and Python 3.11+.

```sh
studio="$PWD"
work=$(mktemp -d)
cd "$work"
bash "$studio/packaging/fetch-macos-inputs.sh" "$work"
inputs="$studio/packaging/macos-arm64-inputs.sha256"
cli=(smol-*-darwin-arm64.tar.gz)
engine=(smolvm-*-darwin-arm64.tar.gz)
python3 "$studio/packaging/package.py" --cli-archive "${cli[0]}" --cli-checksums "$inputs" \
  --runtime-archive "${engine[0]}" --checksums "$inputs" --output dist
```

## Runtime updates

Studio consumes matching Smol CLI and smolvm distributions. Contribute engine changes to smolvm, guest-kernel changes to its libkrunfw dependency, and CLI changes to Smol. Tagged builds download both archives directly from their upstream GitHub Releases and verify the pinned checksums. When the upstream distributions are available, pin their archive checksums and run Studio’s capability checks and affected benchmarks.

The current 1.0.0 preview predates this policy. Its archived 1.36.1 inputs include the CPU quota fix and CLI boot-ticket support. To reproduce those exact inputs, use the packaging instructions at the measured commit. [Historical build](https://github.com/smol-machines/smol-studio/blob/132ccf17736db44cfb0158f8187c7da83722d872/packaging/README.md)
