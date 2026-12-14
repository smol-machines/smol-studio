# Benchmarks

[Studio vs. Docker Desktop and OrbStack](../README.md#smol-studio-vs-docker-desktop-and-orbstack) · [M1 Mac mini results](m1-mini/README.md#results)

| Category | Workload | M4 Max results and method | M1 Mac mini results |
| --- | --- | --- | --- |
| **Idle memory, CPU, and energy** | Memory usage and CPU utilization with an idle HTTP server | [Three-way comparison](resources/http/README.md#results) | [HTTP trials](m1-mini/README.md#results) |
| | CPU energy over ten minutes with an idle database API | [Three-way comparison](resources/energy/README.md#results) | - |
| **Application performance** | Clean NGINX build, edit to HTTP response, port reuse | [Three-way comparison](application-performance/results/nginx-1.37.3/README.md) | [Build trials](m1-mini/README.md#results) |
| | Desktop cold start | [Earlier launch trials](application-performance/README.md#results) | [Launch trials](m1-mini/README.md#results) |
| | Compose startup to first HTTP response, SHA-256 hash of 8 GiB | [Three-way comparison](resources/http/README.md#results) | [Compose and hashing](m1-mini/README.md#results) |
| **Filesystem performance** | Named-volume writes and syncs, host-mounted writes, file-change notifications | [Named volumes](filesystem/named-volumes.md) · [Host mounts and watchers](filesystem/file-watching.md) | - |
| **App size on macOS** | Installed app bundle | [Bundle sizes](app-size/README.md) | [Bundle sizes](app-size/m1-mini.tsv) |

## Reproduce

The host runners use Bash. The filesystem, HTTP, and historical API workloads run Python inside their test containers. The ten-minute power and desktop filesystem comparisons ran on the M4 Max only. [M1 reproduction steps](m1-mini/README.md#reproduce)

To recompute the published M4 Max HTTP and hash medians for all three desktops, run this from the repository root with Bash and jq.

```sh
bash benchmarks/resources/http/report.sh benchmarks/resources/http/trials.csv \
  benchmarks/resources/http/orbstack/kubernetes-off/trials.csv
```

## Compatibility and historical results

- [Developer workflow checks](compatibility/README.md) cover Buildx, Testcontainers, Dev Containers, migration, Rosetta, and Kubernetes.
- [Earlier M1 engine benchmarks](historical/container-engine.md) cover PostgreSQL throughput, container operations, and file I/O with the Studio desktop closed.
