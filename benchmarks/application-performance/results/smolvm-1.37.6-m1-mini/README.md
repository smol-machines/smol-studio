# Packaged smolvm 1.37.6 on an M1 Mac mini

We ran the existing NGINX build and port-reuse benchmarks on macOS 27.0.1, with an 8 GiB M1 Mac mini on AC power. Studio 1.0.0 used smolvm v1.37.6 and the matching CLI from [upstream build 45737277419](https://github.com/smol-machines/smol/actions/runs/45737277419). Docker Desktop was 4.99.0. Each engine ran alone with 8 vCPUs and a 4 GiB VM limit. Build inputs, Docker CLI, Buildx, and compiler job counts were the same. The engine was already running for each build.

Clean builds took 7.00 and 7.40 seconds in Studio and 7.87 and 8.10 seconds in Docker Desktop. Rebuilding after one edit and serving the change took 3.84 and 3.83 seconds in Studio and 3.82 and 3.96 seconds in Docker Desktop.

See the [four build trials](build.tsv) and [24 host HTTP samples](port-reuse.tsv). Trial order was Docker Desktop, Studio, Studio, Docker Desktop.

To repeat, follow the [input preparation steps](../../README.md#reproduce), then use the same prepared inputs for each desktop. Stop the other engine before timing and use a new result directory for each trial.

```sh
TRACE_REPLACEMENT=1 bash benchmarks/application-performance/trial.sh \
  "$context" "$inputs" "$results" "$app" --running
```
