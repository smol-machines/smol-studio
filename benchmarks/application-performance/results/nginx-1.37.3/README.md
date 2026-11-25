# NGINX builds and port reuse with smolvm 1.37.3

We tested the Studio 1.0.0 executable with separately supplied official CLI and engine archives against Docker Desktop 4.56.0 and OrbStack 2.2.5. All three used 14 vCPUs, 8 GiB VM memory limits and Kubernetes off on a 36 GB M4 Max MacBook Pro running macOS 26.1 on battery power. We started one test engine at a time. The engines were already running when each build began. All trials used NGINX 1.28.0 and the same offline compiler image (`sha256:55adfd992cbf300db4983d299eba4958c3896e38472f79f1e7f16796479e2735`).

| Workload | Smol Studio 1.0.0 | Docker Desktop 4.56.0 | Studio vs. Docker Desktop | OrbStack 2.2.5 | Studio vs. OrbStack |
| --- | ---: | ---: | ---: | ---: | ---: |
| Build NGINX from source and load the image | 7.53 s | 8.39 s | 11% faster | 8.14 s | 8% faster |
| Edit one C file, rebuild, and serve the updated page | 4.63 s | 4.45 s | 4% slower | 4.69 s | 1% faster |
| First HTTP response after NGINX reuses a released port | 18.5 ms | 25 ms | 35% faster | 17 ms | 8% slower |

Build and edit times are medians of three trials. Each trial used a fresh builder and compiled four jobs in parallel. The edit changed one C file and ended when the replacement served the new HTTP header. Each port-reuse probe removed the old container, left its port free for 1.3 seconds, and timed the first successful host response after the new container started. The table gives the median of the three trial medians, six probes per trial. Percentages compare the other desktop’s time divided by Studio’s time. [Build samples](build.tsv) · [All 54 port samples](port-reuse.tsv)

## Reproduce

Use the [shared NGINX source, compiler image and setup](../../README.md#reproduce). Set up the three empty Docker engines with identical CPU and memory limits. Test one engine at a time. The run IDs in the samples record the order of the three rounds. Use the same Docker CLI and Buildx binaries for every engine. Set `SMOLVM_BIN` to Studio’s engine for the guest-side check.

```sh
TRACE_REPLACEMENT=1 bash "$scripts/trial.sh" "$context" "$bench/inputs" "$bench/$trial" "$app" --running
```

The `--running` option skips desktop launch timing. The runner checks compiler-cache hit counts, the returned page and the power source. The Studio executable SHA-256 and tool versions are recorded below.

```text
Docker version 29.10.0, build fdd4b8e
github.com/docker/buildx v0.39.0 360040a78d6113dc84e5d4dcdf0f438e1be7a41f
smol 1.37.3 (engine smolvm 1.37.3)
smolvm 1.37.3
2c4b951614c094f0959c6f5c17d1ba0d879e57e88989a193eee36c49b8041119  smol-studio
```
