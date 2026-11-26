# Switching a development project to Studio

We tested Studio 1.0.0 on an M4 Max MacBook Pro with macOS 26.1. The macOS package in this comparison included Smol CLI and smolvm 1.36.1, Docker CLI 29.10.0, Compose 5.7.1, Buildx 0.39.0, and kubectl 1.37.2. The Docker Desktop and OrbStack controls used the same project, clients and image digests.

We also tested an in-place upgrade from public preview 1 to the packaged 1.37.4 runtime. [Database, Kubernetes, and force-stop recovery checks](results/preview-1-upgrade.md)

The Apple Silicon candidate also passed [offline first-start and upgrade checks](results/bundled-engine.md).

| Workload | Smol Studio 1.0.0 | Docker Desktop 4.56.0 | OrbStack 2.2.5 |
| --- | --- | --- | --- |
| Buildx with a dedicated BuildKit container, uncached Dockerfile COPY and RUN, load the image, run and check its contents | Passed | Passed | Passed |
| Repeat the build with the same cache, load and run the image again | Passed | Passed | Passed |
| Testcontainers starts PostgreSQL, connects through its published port, queries it, and stops the container | Passed | Passed | Passed |
| Dev Containers opens the workspace, runs its post-create command, executes in the container, and writes into the host workspace | Passed | Passed | Passed |

To repeat the container checks, run the following on a Mac with Docker CLI, Buildx, Node.js, npm, and jq. We used Node.js 26.13.1, Testcontainers 12.2.2 for PostgreSQL, and Dev Container CLI 0.91.0. The Bash runner installs the test clients in a temporary directory under your home folder. It uses a dedicated builder and removes its test containers, builder, image tag and workspace on exit. The [recorded results](results/) include the package manifest, compatibility checks, and output from the migration, VM, and Kubernetes tests.

```sh
bash benchmarks/compatibility/run.sh smol
bash benchmarks/compatibility/run.sh desktop-linux
bash benchmarks/compatibility/run.sh orbstack
```

## Differences when switching from OrbStack

| Workflow | Studio from this checkout | OrbStack on macOS |
| --- | --- | --- |
| Intel containers on Apple Silicon | The shared Docker workspace runs ARM64 and Intel images when Rosetta is installed. | Both architectures run in the Docker workspace. [Containers](https://docs.orbstack.dev/docker/) |
| Local Docker builds in Kubernetes | Tagged images sync in the background. **Deploy app** waits for the exact build. A raw pod using a just-rebuilt tag can start the previous image. | A pod started immediately after a rebuild ran the new image in our test. [Kubernetes](https://docs.orbstack.dev/kubernetes/) |
| Mac commands from Linux | Install the guest `mac` command and configure SSH to a Mac account with Remote Login. | The guest includes `mac`. [Commands](https://docs.orbstack.dev/machines/commands) |
| Local web bookmarks | **Import containers → OrbStack → Update a local bookmark** converts the URL to `*.smol.localhost`. Copy it into your browser bookmark. | Compose addresses use `service.project.orb.local`. [Domains](https://docs.orbstack.dev/docker/domains) |

Existing Studio installations need to restart their shared workspace once to pick up the updated image publisher. The checks in this section use the updated Studio source with the 1.0.0 package’s runtime and clients. The older package results are [recorded separately](results/native-workflows.txt).

## Move a Compose project with database records

We imported a running two-service project from OrbStack. It had a named PostgreSQL volume, a health check, a Compose network, and an app built from a Dockerfile. The app queried the database by its Compose service name. Its check returned the same total before migration and after rebuilding in Studio. [Compose project and application check](../../tests/fixtures/orbstack-compose/)

To reproduce, start Studio’s container workspace. From the repository root, create a fresh project on the source runtime and insert two orders.

```sh
project=studio-migration-example
file=tests/fixtures/orbstack-compose/compose.yaml
docker --context orbstack compose -p "$project" -f "$file" up -d --build --wait
docker --context orbstack compose -p "$project" -f "$file" exec -T db \
  psql -X -U postgres -v ON_ERROR_STOP=1 -c \
  'CREATE TABLE orders(id int primary key, quantity int); INSERT INTO orders VALUES (1,42),(2,57);'
docker --context orbstack compose -p "$project" -f "$file" exec -T app check-orders
```

Choose **Home → Import from Docker Desktop or OrbStack… → OrbStack**. Select the project’s `app` and `db` containers, review the plan, and confirm the import. Studio stops the originals before copying their data. The import checks the volume contents and ownership. Keep the same project name when rebuilding.

```sh
docker --context smol compose -p "$project" -f "$file" up -d --build --wait
docker --context smol compose -p "$project" -f "$file" exec -T app check-orders
# Order total: 99
```

We repeated the project migration from Docker Desktop and checked the rebuilt app against its copied database there as well. The review identifies settings that need a manual migration, including privileged containers and static container IPs. Kubernetes-managed containers stay with their cluster.

## Run an Intel Linux image on Apple Silicon

Install Rosetta on the Mac and run `smol-studio --prepare-containers`. Existing shared workspaces pick up Rosetta the next time Studio starts the stopped VM. Save running work before stopping it. The Docker daemon stays ARM64.

```sh
docker --context smol run --rm --platform linux/amd64 alpine uname -m
# x86_64
```

We also ran the ARM64 variant and checked the daemon architecture on Studio, Docker Desktop, and OrbStack. [Pinned test](container-architectures.sh) · [M4 Max results](results/workspace-compatibility.txt)

## Run a Mac command from Linux

Enable Remote Login for your Mac account. In the VM, install an OpenSSH client and configure a host named `smol-mac` in `~/.ssh/config` with your Mac’s reachable hostname and username. Authorize the guest’s public key on the Mac, then run `ssh smol-mac` in the guest and verify the host fingerprint. Install the shortcut from the host.

```sh
smol-studio --install-mac-command dev
smol machine exec --name dev -- mac /usr/bin/uname -s
# Darwin
```

## Build an image for a Kubernetes pod

Build a tagged image with ordinary Docker in the shared workspace. While a local cluster is configured, Studio keeps an archive of each tagged image for Kubernetes. **Containers → Kubernetes → Deploy app** waits for the build and deploys it by digest.

For a script that reuses a tag, have Studio print the exact reference when the cluster has it.

```sh
docker --context smol build -t example/app:dev tests/fixtures/kubernetes-local-image
image=$(smol-studio --wait-for-kubernetes-image dev example/app:dev)
kubectl --context smol-dev run example --restart=Never --image="$image" --image-pull-policy=Never
```

Choose **Use dev in terminal** in Studio first. The [reproduction script](local-kubernetes-image.sh) builds twice under one tag and reads each pod’s output. Run it once per desktop with the matching cluster running.

```sh
bash benchmarks/compatibility/local-kubernetes-image.sh smol smol-dev
STUDIO_CLUSTER=dev bash benchmarks/compatibility/local-kubernetes-image.sh smol smol-dev
bash benchmarks/compatibility/local-kubernetes-image.sh desktop-linux docker-desktop
bash benchmarks/compatibility/local-kubernetes-image.sh orbstack orbstack
```

## Linux desktop

Studio 1.0.0 opened and rendered a Wayland window on a Framework Laptop 13 Pro (Intel Core Ultra Series 3) running EndeavourOS. This check covered desktop startup. [Window trace and kernel version](results/shared-workspace/framework-window.txt)

## Packaging the macOS build

The paired 1.36.1 engine launches a VM subprocess with an ownership ticket. Its matching CLI must handle the same launch command when Kubernetes starts the VM. The packager probes both binaries and rejects a mismatched pair. The tested CLI was built from SDK commit `ddfaac3ef67442b2f37e1214f91fa5d4206fb990` with Studio’s [owned-boot patch](https://github.com/smol-machines/smol-studio/blob/132ccf17736db44cfb0158f8187c7da83722d872/packaging/smol-cli-owned-boot.patch). This forwards the original ticket to the engine’s verifier.

The [Apple Silicon build instructions](../../packaging/README.md) identify the tested engine artifact and show how to verify it and package Studio.
