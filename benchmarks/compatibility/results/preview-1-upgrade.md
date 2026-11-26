# Apple Silicon preview upgrade to smolvm 1.37.4

On an M1 Pro running macOS 26.5.1, we installed [public preview 1](https://github.com/smol-machines/smol-studio-downloads/releases/tag/v1.0.0-preview.1) with an empty Docker configuration and VM data directory. We replaced its app bundle at the same path with the [candidate DMG](https://github.com/smol-machines/smol-studio/releases/tag/preview-45728246499-1), keeping the same user data. Studio, the Smol CLI, and smolvm reported versions 1.0.0, 1.37.4, and 1.37.4, respectively.

| Check | Observed result |
| --- | --- |
| PostgreSQL 16 on a named volume | All 1,000 rows survived. The ordered row checksum was `6989a0278f077b8723c8927da5e6c956` before and after the upgrade. Docker kept its daemon identity. |
| Kubernetes deployment | The original deployment kept its UID, became ready (1/1 replicas), and logged the expected output after the cluster restarted. New pods also read both revisions of a locally rebuilt image. [Image test](../local-kubernetes-image.sh) |
| Stale process ID | After restarting the container VM, the engine rejected the previous PID. The replacement process remained running and served the original database. |
| Confirmed process ID | Force stop with the current PID stopped the VM and cleared its PID. Repeating the command failed. On restarting the VM, PostgreSQL recovered the original row checksum. |
| Desktop and clients | The installed desktop launched. Cached and uncached Buildx builds, Testcontainers with PostgreSQL, and Dev Containers workspace writes passed. [Client test script](../run.sh) |

The restart checks exercised the guest VMs. The candidate uses an ad hoc signature and macOS Gatekeeper rejected it in an execution assessment. Developer ID signing, notarization, and a browser install of the signed artifact require a separate run.

## Reproduce

1. In preview 1, run a Compose project with PostgreSQL 16, `restart: unless-stopped`, and a named volume at `/var/lib/postgresql/data`. Create a table and record its checksum using the SQL below. Record the Docker daemon ID with `docker --context smol info --format '{{.ID}}'`.
2. Create a local Kubernetes cluster. Deploy a container with a known log message, wait for the rollout, and record the deployment UID with `kubectl get deployment NAME -o jsonpath='{.metadata.uid}'`.
3. Stop both guest VMs, quit Studio, and replace the app bundle with the candidate. Use the same Docker configuration and VM data directory. Start the container workspace and Kubernetes cluster. Compare the database checksum, daemon ID, deployment UID, and container log.
4. In the test workspace, record the running VM PID with `smolvm machine ls --json`. Stop and restart that VM and record its new PID. Run `smolvm machine stop --name smol-studio-containers --force --pid PID` with the old PID, then the current PID, then the current PID again. Check the inventory after each call and verify the database after restarting the stopped VM.

```sql
CREATE TABLE release_check AS
  SELECT i AS id, md5(random()::text) AS payload FROM generate_series(1, 1000) i;
CHECKPOINT;
SELECT count(*), md5(string_agg(id::text || ':' || payload, ',' ORDER BY id))
FROM release_check;
```

The DMG SHA-256 was `599ac6e833d1ef78986cc83f722bcbe3d1b06c5ea7227710e6aa2f970dfa699a`. The CLI and engine archives matched the digests on their upstream v1.37.4 releases. [Pinned checksums](../../../packaging/macos-arm64-inputs.sha256)
