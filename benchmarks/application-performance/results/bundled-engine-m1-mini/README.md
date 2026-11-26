# Container workspace startup on an M1 Mac mini

| Median of three runs | Registry-backed Studio | Studio with bundled image |
| --- | ---: | ---: |
| First setup with an empty profile | 11.80 s | 7.57 s |
| Restart the same workspace | 1.64 s | 1.61 s |

Both Studio apps were version 1.0.0 with smolvm 1.37.6, Docker Engine 29.10.0, 4 vCPUs and a 4 GiB VM. Each trial timed `smol-studio --prepare-containers` followed by a successful `docker --context smol info`. First setup used empty home, engine data and Docker config directories. Restarts retained those directories. The registry build downloaded the engine image, while the bundled build read it from the installed app.

Docker Desktop 4.99.0 took 3.42 s to reopen its existing 8-vCPU, 4 GiB VM and answer `docker info`. This control includes desktop launch and uses an initialized workspace. We measured no fresh Docker Desktop installation.

The 8 GiB M1 mini ran macOS 27.0.1 on AC power. Each desktop ran separately with Kubernetes off and OrbStack stopped. [All 15 samples](startup.tsv)

## Reproduce

On a dedicated Mac with Docker Desktop running, no containers and OrbStack stopped, supply absolute paths to the two Studio apps and a new results directory. The script stops and restarts Docker Desktop between trials and leaves it running at the end.

```sh
bash benchmarks/application-performance/workspace-start.sh "$registry_app" "$bundled_app" "$results"
```
