# Why the NGINX edit took longer

In the original M4 Max benchmark, Studio served the edit in 5.01 s, Docker Desktop in 4.33 s and OrbStack in 4.46 s. The configure, compile and install step took 3.0, 3.2 and 3.0 s respectively. Each rebuilt one C file. The median interval from the last build log write to the final power-source check was 1.31, 0.43 and 0.45 s. That interval includes container replacement, HTTP verification and runner bookkeeping. The original trials did not time them separately. [Original log timings](results/original.tsv)

## Container replacement

We loaded the same edited NGINX image into all three engines and measured the following steps on the M4 Max. Values are medians.

| Operation | Smol Studio | Docker Desktop | OrbStack |
| --- | ---: | ---: | ---: |
| Kill the server with its Docker bridge attached (3 runs) | 468 ms | 104 ms | 149 ms |
| Disconnect the running server from the bridge (3 runs) | 381 ms | 95 ms | 119 ms |
| Kill the server after disconnecting it (3 runs) | 198 ms | 55 ms | 55 ms |
| First Mac HTTP response after restarting on a released port (6 runs) | 906 ms | 23 ms | 246 ms |

**Network cleanup.** Disconnecting the bridge before killing NGINX moved much of Studio’s shutdown time into the disconnect command. Stack samples from the guest showed Docker waiting in Linux’s `rcu_barrier` while moving a network interface between namespaces. RCU lets the kernel wait until earlier users of network state are finished. [Bridge samples](results/bridge.tsv) · [Guest kernel stacks](results/guest-stacks.txt)

**Port discovery.** We removed the container, left its port unused for 1.3 s, restarted it on the same port and requested the welcome page from the Mac. On Studio, we also requested it from inside the VM in parallel. Studio served the page inside the VM after 39 ms and on the Mac after 906 ms. Its guest agent checks for listening ports once per second. smolvm 1.37.2 uses the same interval. A quick replacement can reuse the existing forward if the agent never sees the port disappear. These forced rediscovery timings do not apply to every edit. [HTTP samples](results/http.tsv) · [smolvm 1.37.2 port watcher](https://github.com/smol-machines/smolvm/blob/v1.37.2/crates/smolvm-agent/src/auto_ports.rs#L29-L50)

In three instrumented edits, Studio took 767–920 ms to remove the old container and another 167–1,092 ms to serve the edited page after the replacement started. Docker Desktop took 259–306 ms and 36–91 ms respectively in two edits. [Whole-edit phase timings](results/edit-phases.tsv)

The follow-up used macOS 26.1 on battery, Docker CLI 29.10.0 and 14 vCPUs per engine. Studio 1.0.0 preview used smolvm 1.36.1, Linux 6.18.60 and Docker Engine 29.10.0. Its ARM64 guest firmware SHA-256 was `40023e9a4a0f6f5eb6860b9fbb70c7592d6a4cbc71729aa1d3563ea647479b96`. Docker Desktop 4.56.0 used Linux 6.12.54 and Engine 29.1.3. Both used 8 GiB VM budgets. OrbStack 2.2.5 used Linux 7.2.12, Engine 29.8.2 and a 16 GiB budget with its existing Kubernetes services running. We ran the probes sequentially while other work was active on the Mac. Use the original controlled trials for end-to-end comparisons.

## Docker port notifications on the M4 Max

We tested a smolvm guest agent that checks listening ports when Docker starts or exits a container. After each `docker run -d` returned, we timed the first verified NGINX response on Mac loopback. The previous container had been removed and its port left unused for 1.3 seconds. [Upstream change](https://github.com/smol-machines/smolvm/pull/2444)

| Guest agent or desktop | Runs | Median host HTTP time |
| --- | ---: | ---: |
| smolvm, one-second polling | 12 | 881 ms |
| smolvm, Docker events and polling | 12 | 19.5 ms |
| Docker Desktop 4.56.0 | 6 | 32.5 ms |

Both agents ran in the same Studio test VM with the same firmware, Linux 6.18.60 and Docker Engine 29.10.0. We tested events, polling, polling, then events, restarting the VM between groups of six. The second pair reused the identical exported NGINX image. Docker Desktop ran the same probe first. Each engine had 14 vCPUs and an 8 GiB memory budget on macOS 26.1 with AC power. Other work was running on the Mac. [Individual HTTP timings](results/port-events-http.tsv)

A quick container replacement can keep its existing port forward. In the single full edit per agent, host HTTP verification took 21 ms with polling and 26 ms with events. Build times varied widely. The measured gain applies when a port needs to be rediscovered. [Whole-edit timings](results/port-events-edit.tsv)

To repeat the agent comparison, build `smolvm-agent` for `aarch64-unknown-linux-musl` in release mode at `5c86c2ea` and `ff729416`. For each build, extract the test runtime’s agent rootfs into a separate directory and install the binary at `usr/local/bin/smolvm-agent`. Start the stopped test VM with `SMOLVM_AGENT_ROOTFS` set to that directory, then run the [replacement probe](probe.sh) with the same local NGINX image. The test used the Studio 1.0.0 preview host runtime. The modified agent is an upstream test build.

## Released smolvm 1.37.3 on the M4 Max

Studio’s existing 1.0.0 desktop started a fresh workspace with the official v1.37.3 CLI and engine supplied externally. After a port had been free for 1.3 s, the median wait for the first host HTTP response was **17.5 ms in Studio** and **24 ms in Docker Desktop 4.56.0**. Both ran the same exported NGINX image six times, on battery with 14 vCPUs and 8 GiB per VM. [Port samples](results/upstream-1.37.3-port.tsv)

The clean builds took 7.785 s in Studio and 8.471 s in Docker Desktop. [Build samples](results/upstream-1.37.3-build.tsv)

One full edit, rebuild and HTTP check took 4.574 s in Studio and 4.586 s in Docker Desktop. Studio spent 724 ms removing the old container and Docker Desktop spent 208 ms. One edit per app is too few to rank overall rebuild speed. [Edit timings](results/upstream-1.37.3-edit.tsv)

To repeat, point Studio’s `--cli` at the [v1.37.3 CLI](https://github.com/smol-machines/smol/releases/tag/v1.37.3) with the [v1.37.3 engine](https://github.com/smol-machines/smolvm/releases/tag/v1.37.3) in its sibling `engine` directory. For this external setup, set `SMOLVM_BOOT_BINARY` to the engine launcher and `SMOLVM_AGENT_ROOTFS` to the engine archive’s extracted `agent-rootfs`. Set `SMOLVM_BIN` to that engine when running the [replacement probe](probe.sh). Studio used Docker Engine 29.10.0 with Linux 6.18.60. Docker Desktop used 29.1.3 with Linux 6.12.54. The full-edit timer began with a running engine, as in the [original trial](../trial.sh). The Studio executable SHA-256 was `2c4b951614c094f0959c6f5c17d1ba0d879e57e88989a193eee36c49b8041119`.

## Reproduce

Follow the [NGINX benchmark setup](../README.md#reproduce) and set `TRACE_REPLACEMENT=1` when running each trial. For Studio, set `SMOLVM_BIN` to its bundled engine to collect the in-guest HTTP sample. Use the same machine data directory as Studio.

```sh
app="/Applications/Smol Studio.app"
TRACE_REPLACEMENT=1 SMOLVM_BIN="$app/Contents/Resources/engine/smolvm" \
  bash "$scripts/trial.sh" smol "$bench/inputs" "$bench/trace-studio" "$app"
```

The runner writes `phases.tsv` for the actual edit. It then runs the [replacement probe](probe.sh) against the edited image and saves individual timings under `replacement/`. To run the probe by itself, pass a local context, an already loaded benchmark image and a new result directory.
