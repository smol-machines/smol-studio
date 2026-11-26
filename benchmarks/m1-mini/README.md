# M1 Mac mini reproduction

We reran the desktop benchmarks on an eight-core Apple M1 Mac mini with 8 GiB of unified memory and macOS 27.0.1 on AC power. Each desktop ran alone with 8 vCPUs, a 4 GiB VM and Kubernetes off. Docker Desktop was 4.99.0 on this Mac and 4.56.0 on the M4 Max.

Packaged runtime build and port-reuse trials: [1.37.6](../application-performance/results/smolvm-1.37.6-m1-mini/README.md) · [1.37.4](../application-performance/results/preview-1-upgrade-m1-mini/README.md)

With automatic engine startup, the Studio candidate reached Docker readiness in 6.21 s on first launch and 0.92 s with an existing stopped workspace. [Desktop launch trials](../application-performance/results/app-launch-m1-mini/README.md)

## Earlier results

Each cell is one observation. The HTTP and hash rows use a fresh desktop launch. Idle memory is the median process footprint during a 30-second window.

| Workload | Smol Studio 1.0.0 | Docker Desktop 4.99.0 | OrbStack 2.2.5 |
| --- | ---: | ---: | ---: |
| **Cold start** (desktop and engine stopped → `docker info` succeeds) | 1.21 s | 3.28 s | 2.09 s |
| Clean NGINX image build | 7.01 s | 7.79 s | 7.12 s |
| Edit one C file, rebuild, and serve the updated page | 3.79 s | 3.85 s | 3.69 s |
| Memory with an idle HTTP server | 574 MiB | 1,261 MiB | 696 MiB |
| CPU with an idle HTTP server (% of one core) | 1.28% | 5.50% | 1.82% |
| Compose startup to first HTTP response (engine running) | 0.95 s | 0.57 s | 0.63 s |
| Hash 8 GiB | 3.75 s | 3.77 s | 3.77 s |

All three hashed 8 GiB within 0.02 seconds of each other. Studio used the least idle memory in the fresh-launch trial. Docker Desktop served the Compose app first.

## What ran

We used the same Studio archive, NGINX 1.28.0 source, offline ARM64 compiler image, four compiler jobs, Docker CLI 29.10.0, and Buildx 0.39.0 as the M4 Max test. The existing engines were stopped before launch. Studio requested its container workspace at launch. Each clean build recorded zero compiler cache hits in 117 calls. Each rebuild recorded 116 and served the changed HTTP header. [Build timings, engine versions, and VM sizes](build.tsv)

We ran the builds in Studio, OrbStack, Docker Desktop order. Immediately after each build trial, we also ran the idle HTTP server and hash on the same VM. In that session the median idle footprints were Studio 2,102 MiB, Docker Desktop 2,354 MiB, OrbStack 1,279 MiB. For the fresh-launch rows above, we restarted each desktop and ran only the HTTP and hash workload, in OrbStack, Studio, Docker Desktop order. A prior Studio attempt from an unshared temporary directory failed its HTTP readiness check and produced no measurement.

The short resource windows used the macOS process counters and requested a background launch. Window visibility was not independently logged. The ten-minute idle database power comparison remains specific to the M4 Max. [Trial summaries](http/trials.csv) · [Raw samples](http/samples.csv) · [Per-process counters](http/processes.csv)

## Reproduce

Use a checkout under your home directory so the HTTP fixture is shared with the VM. Follow the [build and launch instructions](../application-performance/README.md#reproduce) with 8 vCPUs and 4 GiB per VM. Perform one trial per app. With each engine still running, cache the HTTP image and run the [desktop HTTP trial](../resources/http/README.md#reproduce-the-comparison). Then restart each desktop and repeat just the HTTP trial with its image already cached. Use a new output directory for each trial.

The published HTTP trial IDs ending in `1-http` follow a build. Those ending in `2` follow a fresh launch. Read individual rows for these two conditions.

```sh
cat benchmarks/m1-mini/http/trials.csv
```
