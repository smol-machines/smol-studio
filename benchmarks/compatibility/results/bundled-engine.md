# Offline first start on Apple Silicon

We installed the Studio 1.0.0 DMG with smolvm 1.37.6 on an M1 Pro running macOS 26.5.1. We started with empty Studio, Docker and VM data directories. A test launcher added `--deny-cidr 0.0.0.0/0` to Studio’s VM creation command and recorded its arguments. Studio selected `Contents/Resources/docker/engine-image.tar`. The Docker API reported 29.10.0.

| Check | Result |
| --- | --- |
| Offline Compose | Loaded an Alpine image from a local tar, set `pull_policy: never`, and started a Compose service. An outbound IPv4 request from the container failed. |
| Restart | Wrote a marker to a named volume, stopped the service and VM, restarted both, and read the same marker. |
| Existing workspace | Kept the Docker daemon ID and the ordered checksum of 1,000 PostgreSQL rows. The existing Kubernetes deployment rolled out with its original UID. |
| Online workflows in a fresh workspace | Cached and uncached Buildx builds, Testcontainers with PostgreSQL and a Dev Containers workspace write passed. [Reproduction script](../run.sh) |

The tested DMG had SHA-256 `ac4a90fcfa8801a601e03c4d630275e0fdecea8746927b50d8f84069a095eb22`.
