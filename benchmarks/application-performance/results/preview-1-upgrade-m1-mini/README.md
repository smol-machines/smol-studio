# Packaged smolvm 1.37.4 on an M1 Mac mini

We ran the existing NGINX build and port-reuse benchmarks on macOS 27.0.1, with an 8 GiB M1 Mac mini on AC power. Studio 1.0.0 used the packaged 1.37.4 runtime. Docker Desktop was 4.99.0. Each engine ran alone with 8 vCPUs and a 4 GiB VM limit. Build inputs, Docker CLI, Buildx, and compiler job counts were the same. The engine was already running for each build.

See the [four build trials](build.tsv) and [24 host HTTP samples](port-reuse.tsv). Trial order was Docker Desktop, Studio, Studio, Docker Desktop.

To repeat, follow the [input preparation steps](../../README.md#reproduce), then use the same prepared inputs for each desktop. Stop the other engine before timing and use a new result directory for each trial.

```sh
TRACE_REPLACEMENT=1 bash benchmarks/application-performance/trial.sh \
  "$context" "$inputs" "$results" "$app" --running
```
