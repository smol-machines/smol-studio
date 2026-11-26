# Desktop startup and NGINX builds on Apple Silicon

[Current NGINX build and port-reuse results](results/nginx-1.37.3/README.md)

[Desktop launch to Docker readiness on the M1 Mac mini](results/app-launch-m1-mini/README.md)

[First container workspace setup and restart on the M1 Mac mini](results/bundled-engine-m1-mini/README.md)

## Earlier cold-start and build trials

We built NGINX 1.28.0 from source on a 14-core M4 Max MacBook Pro with 36 GB of memory and macOS 26.1. Each desktop had 14 vCPUs and an 8 GiB VM memory budget. Kubernetes was off. All trials ran on battery power with one desktop running at a time.

Studio 1.0.0 used smolvm 1.36.1. Docker Desktop was 4.56.0 and OrbStack was 2.2.5. All three used Docker CLI 29.10.0, Buildx 0.39.0, GCC 14.2.0, and ccache 4.11.3.

- Studio macOS ARM64 archive SHA-256: `196087c2f6cf11b65eed31a01826f9757d271236719c683059b082b8caa2e94a`
- Shared compiler image OCI digest: `sha256:55adfd992cbf300db4983d299eba4958c3896e38472f79f1e7f16796479e2735` ([compiler packages](results/compiler-packages.tsv))

## Results

Median of three trials per desktop, in seconds. Speed percentages divide the other desktop’s time by Studio’s time. A task that takes half as long is 100% faster.

| Workload | Smol Studio 1.0.0 | Docker Desktop 4.56.0 | Studio vs. Docker Desktop | OrbStack 2.2.5 | Studio vs. OrbStack |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Cold start** (desktop and engine stopped → `docker info` succeeds) | 1.54 s | 3.09 s | 101% faster | 1.79 s | 16% faster |
| Clean NGINX image build | 7.66 s | 8.22 s | 7% faster | 8.42 s | 10% faster |
| Edit one C file, rebuild, and serve the updated page | 5.01 s | 4.33 s | 14% slower | 4.46 s | 11% slower |

Studio had the lowest median launch time, but its three launches ranged from 1.21 to 2.49 seconds. OrbStack ranged from 1.66 to 1.87 seconds and Docker Desktop from 3.04 to 3.09 seconds.

Every clean build had zero compiler cache hits in 117 cacheable calls. Every rebuild had 116 hits, and the running server returned the changed header. One initial Docker Desktop launch started an unrelated container. We stopped that workload and repeated the trial with an empty engine. [Individual timings](results/samples.tsv) · [Engine, cache, and power checks](results/checks.tsv)

The edited build step took 3.0 s in Studio and 3.2 s in Docker Desktop. Replacing the running container added the delay. [Network teardown and port timings](replacement/README.md)

## What we timed

- **Desktop cold start to Docker ready.** With both the app and its engine stopped, launch the installed app and poll its explicit local context every 100 ms until `docker info` returns the daemon ID. The workspace already exists. Studio opens to Home, so the runner also invokes its bundled `--prepare-containers` command at launch to request the engine immediately. The Mac stays booted between trials.
- **Clean NGINX build.** Build the ARM64 server with four parallel compiler jobs and load the runnable image into the engine. Each trial uses a fresh BuildKit builder with an empty compiler cache. The source, toolchain, and BuildKit image are available before timing. The build has no network access.
- **One source edit to HTTP response.** Start the clean image and verify the welcome page. Start the timer, change the server header in one C file, rebuild with the previous compiler cache, replace the container on the same published port, and stop the timer when the welcome page arrives with the new header.

## Reproduce

On an Apple Silicon Mac, use the same Docker CLI and Buildx plugin for all three apps. The runner also uses Bash, jq, and the system Perl monotonic clock. Set up the three local Docker contexts and start each engine once before measuring. Use a test workspace with Kubernetes disabled and no containers that start automatically.

Prepare one copy of the NGINX source and compiler image to share across all three desktops. Run this once while one engine is up. The script verifies the source archive checksum and records the compiler image digest.

```sh
scripts="$PWD/benchmarks/application-performance"
bench=$(mktemp -d)
bash "$scripts/prepare.sh" orbstack "$bench/inputs"
```

Quit all three desktops and stop their engines before each trial. For Studio, also stop the shared machine with the bundled engine’s `machine stop --name smol-studio-containers` command. Keep the same previously provisioned workspace, Docker context, and VM data directory for the next launch. Supply the absolute path to the Studio app being tested.

```sh
bash "$scripts/trial.sh" orbstack "$bench/inputs" "$bench/O1" /Applications/OrbStack.app
# After quitting OrbStack and stopping its engine:
bash "$scripts/trial.sh" desktop-linux "$bench/inputs" "$bench/D1" /Applications/Docker.app
# After quitting Docker Desktop and stopping its engine:
bash "$scripts/trial.sh" smol "$bench/inputs" "$bench/S1" "/Applications/Smol Studio.app"
```

Run three trials per desktop in total. We rotated which desktop ran first in each round. The example below lists the exact order. The runner removes its own builder, image, and container. It records build logs and checks the power source before and after each trial.

To calculate medians from your own runs, combine the per-trial timings in run order. Running the [report script](report.sh) without an argument uses the checked-in samples.

```sh
(
  printf 'trial\tcontext\tlaunch_ms\tclean_build_ms\tedit_to_response_ms\n'
  for id in O1 D1 S1 D2 S2 O2 S3 O3 D3; do
    awk -v id="$id" 'NR == 2 {print id "\t" $0}' "$bench/$id/times.tsv"
  done
) > "$bench/samples.tsv"
bash "$scripts/report.sh" "$bench/samples.tsv"
```
