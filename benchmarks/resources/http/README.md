# Idle HTTP server, Compose startup, and hashing on the M4 Max

We built Smol Studio 1.0.0 in release mode with its shared container VM (smolvm 1.36.1, Docker Engine 29.10.0) and ran it against Docker Desktop 4.56.0 (214940, Engine 29.1.3). The host was a 14-core M4 Max MacBook Pro with 36 GB of memory, running macOS 26.1 on AC power. We tested one desktop at a time and requested a hidden window. This earlier test did not independently record on-screen window visibility.

[Earlier Studio 0.1.0 measurements and samples](https://github.com/smol-machines/smol-studio/blob/b740d8bf8982fcb3a1e0174068591eca8449c237/benchmarks/docker-desktop.md)

## Results

### Studio with its bundled smolvm 1.40.5

On 2026-12-15 we measured Smol Studio 1.0.0 again, built from commit `6d8c81d` with the engine it now bundles (smolvm 1.40.5, Docker Engine 29.10.0, 4 CPUs and 4 GiB), on the same machine and with the same runner. Docker Desktop and OrbStack were not measured again: their columns are the earlier results below. The app ran hidden with a profile of its own; other programs were running on the host, which the sampler does not count but which can slow the timed rows.

|  | Smol Studio 1.0.0, smolvm 1.40.5 | Earlier Studio build |
| --- | ---: | ---: |
| Memory with the server idle | 618 MiB (605–619) | 752 MiB (567–794) |
| CPU with the server idle | 1.24% (1.23–1.31) | 0.96% (0.92–1.55) |
| Start container and serve first request | 0.59 s (0.58–0.65) | 0.72 s (0.63–1.00) |
| Hash 8 GiB (one-CPU limit) | 4.69 s (4.65–4.71) | 5.04 s (4.56–5.22) |
| CPU energy to hash 8 GiB | 4.51 J (4.51–4.52) | 4.64 J (4.59–4.65) |
| CPU energy with the server idle for 30 seconds | 0.021 J (0.019–0.021) | 0.047 J (0.044–0.066) |
| Empty desktop: memory | 603.3 MiB | 597.2 MiB |
| Empty desktop: CPU | 1.052% | 0.872% |
| Empty desktop: CPU energy | 0.01960 J | 0.04363 J |

Idle CPU is higher than in the earlier build and idle memory lower. [Trial results](studio-1.40.5/trials.csv) · [Sampled counters](studio-1.40.5/samples.csv) · [Process breakdown](studio-1.40.5/processes.csv)

```sh
bash report.sh studio-1.40.5/trials.csv
```

### Earlier three-way comparison

These measurements used an earlier Studio development build. [Studio preview hash results](hash/refill/README.md)

With the Compose server idle for 30 seconds, macOS estimated 0.047 J of CPU energy for Studio and 0.975 J for Docker Desktop. The 95% difference amounts to about 31 mW during this 30-second sample, which began five seconds after startup. The VM allocations also differed. [Ten-minute energy comparison with matched VM allocations](../energy/README.md)

OrbStack 2.2.5 ran separately on the same host with Kubernetes off and a 16 GiB VM. The table gives medians and ranges across three trials per app. Startup begins with the desktop app running.

|  | Smol Studio 1.0.0 | Docker Desktop 4.56.0 | OrbStack 2.2.5 |
| --- | ---: | ---: | ---: |
| Memory with the server idle | 752 MiB (567–794) | 1,946 MiB (1,878–2,014) | 1016 MiB (1010–1070) |
| CPU with the server idle | 0.96% (0.92–1.55) | 5.22% (4.59–12.88) | 1.79% (1.64–2.03) |
| Start container and serve first request | 0.72 s (0.63–1.00) | 0.79 s (0.70–0.85) | 0.51 s (0.49–0.57) |
| [Hash 8 GiB (one-CPU limit)](hash/README.md) | 5.04 s (4.56–5.22) | 4.85 s (4.62–4.87) | 4.66 s (4.63–4.68) |
| CPU energy to hash 8 GiB | 4.64 J (4.59–4.65) | 4.72 J (4.66–4.75) | 4.66 J (4.59–4.74) |
| CPU energy with the server idle for 30 seconds | 0.047 J (0.044–0.066) | 0.975 J (0.968–3.264) | 0.160 J (0.071–0.170) |

With no containers running, we also took one 30-second sample for Studio and Docker Desktop after six minutes of inactivity.

| Empty desktop | Smol Studio 1.0.0 | Docker Desktop 4.56.0 |
| --- | ---: | ---: |
| Memory | 597.2 MiB | 1,916.8 MiB |
| CPU | 0.872% | 6.068% |
| CPU energy | 0.04363 J | 1.15100 J |

Both apps kept their VM running after the last container exited.

[Trial results](trials.csv) · [Sampled counters](samples.csv) · [Process breakdown](processes.csv)

## What changed with Kubernetes off?

With CoreDNS and the local-path provisioner running, OrbStack used 0.927 J of estimated CPU energy during the idle window. With Kubernetes off, it used 0.160 J. CPU use went from 13.80% to 1.79% of one core and memory went from 1,438 MiB to 1,016 MiB.

[Earlier report with Kubernetes enabled](https://github.com/smol-machines/smol-studio/blob/d33dab865c9bfb540010923e3be08d68f5069b72/benchmarks/orbstack.md) · [Kubernetes-on samples](orbstack/kubernetes-on/)

[OrbStack trials and counters with Kubernetes off](orbstack/kubernetes-off/trials.csv)

## Reproduce the comparison

Recompute the published medians from the repository root.

```sh
cd benchmarks/resources/http
bash report.sh trials.csv orbstack/kubernetes-off/trials.csv
```

Keep the checkout under your home directory so the Studio VM can mount the test site. Run the remaining commands from the same directory.

To collect new measurements, use an Apple Silicon Mac with Xcode Command Line Tools, jq, the desktop apps under test, and the Docker CLI with Compose. The Bash runner reads the monotonic clock with macOS’s built-in Perl. Compile the macOS sampler once.

```sh
clang -O2 -fobjc-arc -framework Foundation ../energy/sample.m resource.c -o sample
```

Cache the exact image in both engines before timing. With Docker Desktop open, run the following commands. Repeat with Smol Studio open, passing `smol` as the context.

```sh
bash cache-image.sh desktop-linux
```

Before opening each app, record any detached Docker cagent processes left over from previous sessions. The sampler excludes those exact PIDs and executable paths.

```sh
export SMOL_BENCH_BASELINE="$(mktemp)"
ps -axwwo pid=,comm= | awk '$0 ~ /\/Docker.app\/Contents\/Resources\/bin\/cagent$/ {print}' > "$SMOL_BENCH_BASELINE"
```

Use AC power. Quit the other desktop and stop its container VM before switching apps. Run one app at a time, hide its window, and start each trial with zero running containers on its endpoint. Keep the same Docker CLI and Compose version for both. Run these blocks in order from the benchmark directory. The driver checks HTTP readiness and the hash, saves the samples, and removes its own Compose project.

```sh
# Docker Desktop open
bash run-trial.sh docker runs/D1

# Quit Docker Desktop and open Smol Studio
bash run-trial.sh studio runs/S1
bash run-trial.sh studio runs/S2
bash run-trial.sh studio runs/S-empty --empty

# Quit Smol Studio and open Docker Desktop
bash run-trial.sh docker runs/D2
bash run-trial.sh docker runs/D3
bash run-trial.sh docker runs/D-empty --empty

# Quit Docker Desktop and open Smol Studio
bash run-trial.sh studio runs/S3
```

Each `--empty` run waits six minutes before sampling. Summarize each app’s results separately.

```sh
bash report.sh runs/S1 runs/S2 runs/S3 runs/S-empty
bash report.sh runs/D1 runs/D2 runs/D3 runs/D-empty
```

For OrbStack, stop Kubernetes with `orbctl stop k8s` if enabled. With its window hidden and no running containers, use the same sampler and fixture.

```sh
BENCH_IMAGE_PREFIX=public.ecr.aws/docker/library/ bash cache-image.sh orbstack
for trial in O1 O2 O3; do bash run-trial.sh orbstack "runs/$trial"; done
bash report.sh --publish results-orbstack runs/O1 runs/O2 runs/O3
```

Restore Kubernetes with `orbctl start k8s` if it was enabled before testing.

## Workload

All three apps used Docker CLI 29.10.0 and Compose 5.7.1. The [Compose file](compose.yaml) starts an HTTP server with one CPU, 256 MiB of memory, a read-only host folder, and a published port. Each trial started with zero running containers on the tested endpoint. Studio used a fresh VM with 4 vCPUs and 4 GiB of RAM. Docker Desktop kept its existing VM settings and reported 14 CPUs and 7.65 GiB of memory. OrbStack reported 14 CPUs and 15.66 GiB of memory. All three used the same per-container limits. Studio’s guest reported that its kernel could not enforce a separate swap limit. The trials used the same cached Linux ARM64 image. Studio and Docker Desktop had identical filesystem layers and image config `sha256:0634ddd6fbc80b559647af2986d53aed536f89a8a29ea86fbf848d1e6e8c0b18`.

1. Time `docker compose up -d` through the first successful HTTP request from the host. Check that the response matches the [test file](site/ready).
2. Wait five seconds, then sample the app for 30 seconds with the server running and no requests.
3. Inside the container, hash a 1 MiB block of `x` bytes 8,192 times with SHA-256. Time the command and check that all three engines return the same digest.
4. Run `docker compose down --volumes` after each trial. For the separate empty-app measurement, leave the app open and make no Docker API calls for six minutes, then sample for 30 seconds.

Studio and Docker Desktop ran in the order Docker, Studio, Studio, Docker, Docker, Studio. OrbStack ran three trials in a separate session. Each trial created a fresh container from a cached image with the desktop app already running. Startup includes the Compose and port-lookup commands. It excludes launching the desktop and downloading the image.

The trial runner verifies the 8 GiB hash against `4648a8564e93a3edbb4c578fd59a8ea5a3339e72cf4246351496fbdcfdd2d767`. The HTTP server and hash run inside the pinned container. [Trial runner](run-trial.sh)

To repeat just the resource window, open the desktop and hide its window. Use a session without unrelated Apple Virtualization VMs. The sampler counts the Apple VM service with Docker Desktop.

```sh
./sample studio -- studio-window.csv studio-processes.csv sleep 30
```

Publish the results from a completed set of trials, including the process breakdown. Use a fresh output directory to keep earlier runs.

```sh
bash report.sh --publish results runs/D1 runs/S1 runs/S2 runs/D2 runs/D3 runs/S3 runs/D-empty runs/S-empty
```

## What the numbers include

We sampled macOS process counters about twice a second. For Studio, the group included its GUI, bind-mount watcher, shared VM, and their children. For Docker Desktop, it included its GUI, Electron helpers, backend, virtualization process, Apple’s Virtual Machine Service, and their children. The sampler checked that each app’s GUI was present. The Studio bind-mount watcher is included as a separate executable row.

Memory is the median sum of the processes’ physical footprints in MiB. Shared pages and VM accounting can affect that sum. CPU is the change in user plus system CPU time divided by elapsed time, with 100% equal to one core. CPU energy is the change in macOS’s per-process `ri_energy_nj` estimate, summed in joules. Short-lived processes between samples can be missed. [macOS counter reader](resource.c)

During the original Studio and Docker Desktop trials, an existing OrbStack session remained open outside the process totals. Docker’s root networking helper `com.docker.vmnetd` had inaccessible counters and was excluded. Detached Docker cagent processes that predated a desktop session were excluded by PID and executable. CPU energy excludes the screen and other system power use. Battery runtime was not tested.
