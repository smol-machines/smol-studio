<p align="center">
  <img src="assets/brand-mark.png" alt="Smol Studio" width="80">
</p>

<p align="center">
  <a href="https://github.com/smol-machines/smol-studio/actions/workflows/studio.yml"><img src="https://github.com/smol-machines/smol-studio/actions/workflows/studio.yml/badge.svg?branch=main" alt="Desktop CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache_2.0-blue.svg" alt="Apache 2.0 license"></a>
  <a href="https://discord.gg/E5r8rEWY9J"><img src="https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&amp;logoColor=white" alt="Join the Smol community on Discord"></a>
</p>

# Smol Studio

Smol Studio is a Docker Desktop replacement for running containers and testing code in local Linux sandboxes powered by smolvm. In our idle web server test on an M-series MacBook, Studio had **68% lower memory usage** and **76% lower CPU utilization** than Docker Desktop.

![Linux VM console in Smol Studio](assets/machine-console.png)

## Try Studio

[Download the Apple Silicon preview (DMG)](https://github.com/smol-machines/smol-studio-downloads/releases/download/v1.0.0-preview.1/smol-studio-1.0.0-darwin-arm64.dmg). Open the DMG and drag **Smol Studio** to **Applications**. This build is ad hoc signed and has not been notarized by Apple. [First-launch instructions and checksum](https://github.com/smol-machines/smol-studio-downloads#apple-silicon-preview)

Local containers, Compose, Kubernetes, and Linux VMs work without a Smol account. Sign in to use Smol Cloud.

Opening Studio starts the shared Docker and Compose VM in the background. It mounts your home directory for project bind mounts. Choose **Home → Open project…**, select your Compose folder, and click **Run project**. Check the services with `docker --context smol compose ps`.

For a separate sandbox, choose **Machines → New machine → On this computer**. Each machine has its own Linux kernel. Host folder sharing is opt-in. To run offline, turn off **Allow outbound network access** and leave published ports empty.

To run from source, use Rust 1.95+ and `cargo run --locked --bin smol-studio`. Containers require the Smol CLI, a compatible smolvm engine, and Docker CLI with Compose. The macOS package bundles them. Local VMs on Linux require access to `/dev/kvm`. [macOS build instructions](packaging/README.md)

## Smol Studio vs. Docker Desktop and OrbStack

Tested on an M-series MacBook. [Results on a second M-series Mac](benchmarks/m1-mini/README.md) · [Raw samples and reproduction scripts](benchmarks/README.md)

### Idle memory, CPU, and energy

| Workload | Smol Studio 1.0.0 | Docker Desktop 4.56.0 | Studio vs. Docker Desktop | OrbStack 2.2.5 | Studio vs. OrbStack |
| --- | ---: | ---: | ---: | ---: | ---: |
| Memory usage with an idle HTTP server | 618 MiB | 1,946 MiB | 68% lower memory usage | 1,016 MiB | 39% lower memory usage |
| CPU utilization with an idle HTTP server (% of one core) | 1.24% | 5.22% | 76% lower CPU utilization | 1.79% | 31% lower CPU utilization |
| Average CPU power from macOS counters, idle database API (two 10-minute runs) | 1.8 mW | 34.3 mW | 95% lower CPU power | 4.1 mW | 56% lower CPU power |

Studio's idle memory, idle CPU and Compose startup were re-measured on 2026-12-15 with its bundled smolvm 1.40.5; the Docker Desktop and OrbStack figures, and the other rows, are from the earlier runs on the same machine. VM memory limits for the HTTP test were 4 GiB (Studio), 8 GiB (Docker Desktop), and 16 GiB (OrbStack). The power test used 8 GiB each. [Energy measurements](benchmarks/resources/energy/README.md#results) · [Empty-desktop results](benchmarks/resources/http/README.md#results)

### Application performance

Compose starts use a cached image. The hash row times the full Compose command, including Python startup.

| Workload | Smol Studio 1.0.0 | Docker Desktop 4.56.0 | Studio vs. Docker Desktop | OrbStack 2.2.5 | Studio vs. OrbStack |
| --- | ---: | ---: | ---: | ---: | ---: |
| Compose startup to first HTTP response (engine running) | 0.59 s | 0.79 s | 26% faster | 0.51 s | 15% slower |
| [Hash 8 GiB (one-CPU limit)](benchmarks/resources/http/hash/refill/README.md) | 4.64 s | 4.68 s | 1% faster | 5.27 s | 14% faster |
| Build NGINX from source and load the image | 7.53 s | 8.39 s | 11% faster | 8.14 s | 8% faster |
| Edit one C file, rebuild, and serve the updated page | 4.63 s | 4.45 s | 4% slower | 4.69 s | 1% faster |
| First HTTP response after NGINX reuses a released port | 18.5 ms | 25 ms | 35% faster | 17 ms | 8% slower |

The NGINX tests used Smol Studio 1.0.0 with external smolvm 1.37.3. Each desktop ran three build trials and six port-reuse checks per trial on the same MacBook, each limited to 14 vCPUs and 8 GiB. [Method and samples](benchmarks/application-performance/results/nginx-1.37.3/README.md)

### Filesystem performance

| Workload | Smol Studio 1.0.0 | Docker Desktop 4.56.0 | Studio vs. Docker Desktop | OrbStack 2.2.5 | Studio vs. OrbStack |
| --- | ---: | ---: | ---: | ---: | ---: |
| Create 1,000 files in a named volume | 18.5 ms | 21.3 ms | 15% faster | 18.8 ms | 2% faster |
| Overwrite 1,000 files in a named volume | 27.3 ms | 27.1 ms | 1% slower | 17.6 ms | 36% slower |
| Overwrite and sync each of 100 files in a named volume | 56.7 ms | 74.3 ms | 31% faster | 92.7 ms | 63% faster |
| Overwrite 1,000 host-mounted files | 319.5 ms | 242.4 ms | 24% slower | 84.8 ms | 73% slower |
| Host edit to file watcher acknowledgment | 12.0 ms | 12.3 ms | 3% faster | 100.4 ms | 737% faster |

### Installed app size

| App | Installed bundle size | Space saved with Studio |
| --- | ---: | ---: |
| Smol Studio 1.0.0 (bundled engine) | 450 MiB | - |
| Docker Desktop 4.99.0 | 2,136 MiB | 79% |
| OrbStack 2.2.5 | 702 MiB | 36% |

The Studio candidate includes its engine image. VM disks, user images and volumes are stored separately. [Size measurements](benchmarks/app-size/README.md)

## Migration

Choose **Home → Import from Docker Desktop or OrbStack…**. Confirming stops the selected containers and copies their writable files and volumes. [Compose migration walkthrough](benchmarks/compatibility/README.md#move-a-compose-project-with-database-records)

## Development

Studio uses Rust, egui, and wgpu for GPU-accelerated rendering. [Build and test commands](.github/workflows/studio.yml) · [Tested workflows](benchmarks/compatibility/README.md) · [Smol documentation](https://www.smolmachines.com/docs/)
