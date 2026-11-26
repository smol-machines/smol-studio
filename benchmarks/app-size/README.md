# App size on Apple Silicon

The Apple Silicon candidate includes its Docker engine image for offline setup. The DMG is 258.7 MiB (271,278,302 bytes).

| Installed app on M1 Mac mini | Size |
| --- | ---: |
| Smol Studio 1.0.0 (bundled engine) | 450 MiB |
| Docker Desktop 4.99.0 | 2,136 MiB |
| OrbStack 2.2.5 | 702 MiB |

[Bundle measurements in KiB](m1-mini-bundled-engine.tsv)

## Public preview 1

We measured the installed Apple Silicon bundles on an M4 Max running macOS 26.1. Studio came from the [public 1.0.0 preview 1 DMG](https://github.com/smol-machines/smol-studio-downloads/releases/tag/v1.0.0-preview.1) and included kubectl v1.37.2. Studio includes its engine, CLI, Docker tools, and guest templates. VM disks, container images, volumes, caches, and any helpers installed outside the app bundle are outside this measurement.

| App | Version | Bundle size |
| --- | --- | ---: |
| Smol Studio | 1.0.0 | 347 MiB |
| Docker Desktop | 4.56.0 | 2,219 MiB |
| OrbStack | 2.2.5 | 702 MiB |

In the earlier M1 mini test, Studio occupied 347 MiB and OrbStack occupied 702 MiB. Docker Desktop 4.99.0 occupied 2,136 MiB, so Studio’s bundle used 84% less space there too. [M1 size measurements](m1-mini.tsv)

The public preview DMG is 164,031,207 bytes (156.4 MiB). The table compares installed bundles. [Preview 1 measurements in KiB](m4-max-preview-1.tsv) · [Earlier M4 Max measurements](m4-max.tsv)

Before bundling the engine image, the 1.37.6 runtime candidate occupied 349 MiB on the M1 mini. [1.37.6 measurements](m1-mini-smolvm-1.37.6.tsv) · [1.37.4 measurements](m1-mini-smolvm-1.37.4.tsv)

## Reproduce

On macOS, pass the paths to the installed apps or unpacked bundles. The script reads the version from each bundle and measures allocated space with `du -sk`. Divide KiB by 1,024 to get MiB.

```sh
bash benchmarks/app-size/measure.sh "/Applications/Smol Studio.app" /Applications/Docker.app /Applications/OrbStack.app
```
