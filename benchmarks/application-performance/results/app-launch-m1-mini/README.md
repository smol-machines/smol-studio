# Desktop launch to Docker readiness

Opening the Studio 1.0.0 candidate on an M1 Mac mini made the Docker API available in **6.21 s** with an empty profile and **0.92 s** with an existing stopped workspace. Docker Desktop 4.99.0 reopened its existing workspace in **3.05 s**. Each figure is the median of three launches. [Raw timings](samples.tsv)

We launched Studio’s desktop executable with the bundled smolvm 1.37.6 and Docker engine image. We timed from process launch to the first successful `docker --context smol info`, with no UI interaction or preparation command. The second launch reused the same data after stopping both Studio and its VM. We measured Docker Desktop from `open -a` to a successful `docker info` with its engine stopped and its existing data intact.

The eight-core M1 mini ran macOS 27.0.1 on AC power with 8 GiB of memory. Studio used its default 4 vCPUs and 4 GiB, Docker Desktop used 8 vCPUs and 4 GiB. Kubernetes and OrbStack were off. The engines ran separately.

To repeat on a dedicated Mac, start Docker Desktop with no containers. Supply the installed Studio app and a new results directory. The script leaves Docker Desktop running after the final trial.

```sh
bash benchmarks/application-performance/app-launch.sh "$studio_app" "$results"
```
