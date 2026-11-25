"""Keep signed macOS runtime resources immutable after first use."""
import hashlib
import gzip
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import struct
import subprocess
import tarfile
import tempfile


def validate_studio_capabilities(cli: Path, engine: Path):
    """Reject a desktop bundle whose runtimes cannot serve its shipped views."""
    suffix = '.exe' if os.name == 'nt' else ''
    probes = [(cli / ('smol' + suffix), ['kubernetes', '--help'], 'Kubernetes CLI'),
              (engine / ('smolvm' + suffix), ['machine', 'image-feed', '--help'],
               'Kubernetes local image support'),
              (cli / ('smol' + suffix), ['machine', 'ssh-config', '--help'],
               'environment editor connections'),
              (engine / ('smolvm' + suffix), ['machine', 'ssh-config', '--help'],
               'environment SSH support'),
              (cli / ('smol' + suffix),
               ['machine', 'ls', '--local', '--json', '--watch', '--name',
                'studio-capability-probe', '--help'], 'saved app observation'),
              (cli / ('smol' + suffix),
               ['machine', 'checkpoint-requirements', '--local', '--name',
                'studio-capability-probe', '--help'], 'cloud move compatibility checks'),
              (engine / ('smolvm' + suffix),
               ['machine', 'checkpoint-requirements', '--name',
                'studio-capability-probe', '--help'], 'checkpoint reader requirements'),
              (engine / ('smolvm' + suffix), ['machine', 'stop', '--force', '--pid', '2', '--help'],
               'verified machine power-off')]
    if os.name == 'posix':
        probes.append((engine / 'smolvm', ['engine', 'files', '--socket', 'studio-probe.sock',
                                          '--container', 'studio-probe', 'list', '/', '--json', '--help'],
                       'native container file browsing'))
        for executable in (cli / 'smol', engine / 'smolvm'):
            probes.append((executable, ['machine', 'create', '--gpu', '--gpu-vram', '512', '--help'],
                           'local Vulkan machines'))
    environment = {key: value for key, value in os.environ.items()
                   if not key.startswith(('SMOL', 'DOCKER_', 'BUILDX_', 'DYLD_'))}
    # --help checks command availability without reading accounts or booting VMs.
    def supports(executable, arguments, capability):
        try:
            result = subprocess.run([str(executable), *arguments], env=environment,
                                    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                    stderr=subprocess.PIPE, timeout=15, check=False)
        except (OSError, subprocess.TimeoutExpired) as error:
            raise ValueError(f'The bundled runtime cannot provide {capability}.') from error
        return result.returncode == 0

    for executable, arguments, capability in probes:
        if not supports(executable, arguments, capability):
            raise ValueError(f'The bundled runtime lacks {capability}; build a matching CLI and engine before packaging Studio.')

    # Kubernetes re-executes the CLI itself for a VM launch. Engine releases
    # that issue a launch ticket require the CLI to consume that same ticket.
    boot = ['_boot-vm-owned', '--help']
    if supports(engine / ('smolvm' + suffix), boot, 'VM launch tickets') and not supports(
            cli / ('smol' + suffix), boot, 'VM launch tickets'):
        raise ValueError('The bundled CLI lacks the engine’s owned VM boot command. '
                         'Build a matching CLI before packaging (see benchmarks/compatibility/README.md).')


def _host_appledouble(member, archive):
    """Recognize host metadata sidecars, never Linux guest files or ordinary dotfiles."""
    path = PurePosixPath(member.name)
    if (not member.isfile() or not path.name.startswith('._') or len(path.name) <= 2 or
            'agent-rootfs' in path.parts[:2] or member.size < 26):
        return False
    try:
        parent, separator, name = member.name.rpartition('/')
        archive.getmember(parent + separator + name[2:])
    except KeyError:
        return False
    with archive.extractfile(member) as stream:
        header = stream.read(26)
        if len(header) != 26:
            return False
        magic, version, _, count = struct.unpack('>II16sH', header)
        if magic != 0x00051607 or version != 0x00020000 or not count:
            return False
        table_end = 26 + count * 12
        if table_end > member.size:
            return False
        entries = stream.read(count * 12)
        if len(entries) != count * 12:
            return False
        return all(offset >= table_end and offset + length <= member.size
                   for _, offset, length in struct.iter_unpack('>III', entries))


def extract_runtime_tar(source, destination):
    """Extract payloads safely without making AppleDouble metadata signed resources.

    macOS tar can emit ._ companions for extended attributes. Python extracts
    them as files, but ditto consumes them as metadata on ZIP extraction, which
    breaks a signature that sealed those paths as ordinary bundle resources.
    """
    with tarfile.open(source) as archive:
        def member_filter(member, directory):
            parts = PurePosixPath(member.name).parts
            guest = (len(parts) >= 2 and parts[1] == 'agent-rootfs' and
                     '..' not in parts and not member.name.startswith('/'))
            guest_link = (member.issym() and member.linkname.startswith('/') and
                          len(parts) > 2 and guest)
            if guest_link:
                parent = (Path(directory) / member.name).parent.resolve()
                if not parent.is_relative_to(Path(directory).resolve()):
                    raise ValueError('Guest symlink parent escapes the archive.')
                return member
            safe = tarfile.data_filter(member, directory)
            if safe is not None and _host_appledouble(member, archive):
                return None
            if safe is not None and guest and (member.isdir() or member.isfile() or member.islnk()):
                # These checksum-verified guest modes become the Linux filesystem,
                # including sticky temporary directories and private/read-only files.
                # Keep data_filter's path/link checks and ignored host ownership.
                safe = safe.replace(mode=stat.S_IMODE(member.mode))
            return safe
        archive.extractall(destination, filter=member_filter)


def verify_macos_archive(archive, original_app, extracted):
    """Check the shipped ZIP, including permissions and links, before publishing its checksum."""
    subprocess.run(['ditto', '-x', '-k', str(archive), str(extracted)], check=True)
    restored = Path(extracted) / original_app.parent.name / original_app.name
    before, after = _asset_manifest(original_app), _asset_manifest(restored)
    changed = sorted(name for name in before.keys() | after.keys() if before.get(name) != after.get(name))
    if changed:
        raise ValueError('The macOS archive changed application files, modes or symlinks: '
                         + ', '.join(changed[:8]))
    subprocess.run(['codesign', '--verify', '--deep', '--strict', str(restored)], check=True)


def _asset_manifest(root: Path):
    """Fingerprint assets without following guest or library symlinks."""
    result = {}

    def record(path):
        mode = path.lstat().st_mode
        name = str(path.relative_to(root))
        if stat.S_ISLNK(mode):
            result[name] = ('link', os.readlink(path))
        elif stat.S_ISDIR(mode):
            result[name] = ('directory', stat.S_IMODE(mode))
        elif stat.S_ISREG(mode):
            digest = hashlib.sha256()
            with path.open('rb') as source:
                for chunk in iter(lambda: source.read(1024 * 1024), b''):
                    digest.update(chunk)
            result[name] = ('file', stat.S_IMODE(mode), digest.hexdigest())
        else:
            raise ValueError(f'Unsupported runtime asset: {path}')

    if root.is_symlink():
        raise ValueError(f'Runtime asset root must not be a symlink: {root}')
    record(root)
    if root.is_dir():
        def fail(error):
            raise error
        for directory, directories, files in os.walk(root, followlinks=False, onerror=fail):
            for name in directories + files:
                record(Path(directory) / name)
    return result


def validate_matching_runtimes(cli: Path, engine: Path):
    """Both host binaries must ship the same guest, VMM libraries and disk seeds.

    Matching version labels alone do not establish compatibility between builds
    from different branches. This checks the shared assets before signing.
    """
    groups = [('lib',), ('agent-rootfs', 'agent-rootfs.tar.zst', 'agent-rootfs.tar.gz', 'agent-rootfs.tar'),
              ('storage-template.ext4', 'storage-template.ext4.zst'),
              ('overlay-template.ext4', 'overlay-template.ext4.zst')]
    for alternatives in groups:
        left = {name: _asset_manifest(cli / name) for name in alternatives
                if (cli / name).exists() or (cli / name).is_symlink()}
        right = {name: _asset_manifest(engine / name) for name in alternatives
                 if (engine / name).exists() or (engine / name).is_symlink()}
        if not left or not right or left != right:
            raise ValueError(f'CLI and engine runtime assets differ: {alternatives[0]}; '
                             'rebuild both distributions with the same runtime assets.')


def validate_disk_templates(root: Path):
    """Require the assets needed to create and checkpoint machines without mkfs."""
    for name in ('storage-template.ext4', 'overlay-template.ext4'):
        candidates = (root / name, root / (name + '.zst'))
        if not any(path.is_file() and path.stat().st_size > 0 for path in candidates):
            raise ValueError(f'Runtime bundle {root.name} is missing a nonempty {name} or {name}.zst')


def validate_gpu_assets(engine: Path, system: str):
    """Check the guest loader and Venus driver in the exact rootfs Studio will install."""
    if system == 'darwin':
        for name in ('libvirglrenderer.1.dylib', 'libMoltenVK.dylib', 'libepoxy.0.dylib'):
            library = engine / 'lib' / name
            if not library.is_file() or not library.stat().st_size:
                raise ValueError(f'Missing macOS GPU library: {name}')
    prefix = PurePosixPath('usr/local/lib/smolvm-vulkan')
    required = ('libvulkan_virtio.so', 'virtio_icd.json', 'loader/libvulkan.so.1')
    def check(stream):
        files = {}
        with tarfile.open(fileobj=stream, mode='r|*') as guest:
            for member in guest:
                path = PurePosixPath(member.name)
                if path.is_relative_to(prefix):
                    files[path] = member
        for name in required:
            path = prefix / name
            member = files.get(path)
            if member and member.issym():
                member = files.get(path.parent / member.linkname)
            if not member or not member.isfile() or not member.size:
                raise ValueError(f'Missing guest Vulkan asset: {name}')
    compressed = engine / 'agent-rootfs.tar.zst'
    if compressed.is_file():
        with subprocess.Popen(['zstd', '-dc', str(compressed)], stdout=subprocess.PIPE) as decoder:
            check(decoder.stdout)
            decoder.stdout.read()
            if decoder.wait():
                raise ValueError('Could not read the compressed Vulkan guest rootfs.')
    else:
        archive = engine / 'agent-rootfs.tar.gz'
        with (archive if archive.is_file() else engine / 'agent-rootfs.tar').open('rb') as stream:
            check(stream)


def archive_guest_rootfs(root: Path):
    """Keep guest symlinks inside an archive, where macOS cannot mistake them for host links.

    The engine already discovers this archive beside its executable and extracts
    it into the user cache, preserving the Linux filesystem's links and modes.
    """
    guest = root / 'agent-rootfs'
    if guest.is_symlink():
        raise ValueError('The guest rootfs must be a real directory.')
    if not guest.is_dir():
        if any((root / name).is_file() and (root / name).stat().st_size > 0 for name in
               ('agent-rootfs.tar.zst', 'agent-rootfs.tar.gz', 'agent-rootfs.tar')):
            return
        raise ValueError('The runtime bundle has no guest rootfs.')
    with tempfile.TemporaryDirectory(dir=root) as temporary:
        archive = Path(temporary) / 'agent-rootfs.tar.gz'
        def cache_root(member):
            # The engine writes .extracted before publishing this root. A
            # sealed root prevents that marker and makes later calls try to
            # replace the unmarked cache; guest files/subdirs keep their modes.
            if member.name == '.' and member.isdir():
                member.mode |= stat.S_IWUSR
            return member
        with archive.open('wb') as raw, gzip.GzipFile(filename='', fileobj=raw, mode='wb', mtime=0) as compressed:
            with tarfile.open(fileobj=compressed, mode='w', dereference=False) as output:
                output.add(guest, arcname='.', filter=cache_root)
        archive.replace(root / 'agent-rootfs.tar.gz')
    # Input distributions may already be sealed. Make only these consumed
    # directories removable after archiving their original modes; never follow
    # a guest symlink into the host filesystem.
    for directory, _, _ in os.walk(guest, followlinks=False):
        path = Path(directory)
        path.chmod(stat.S_IMODE(path.stat().st_mode) | stat.S_IWUSR)
    shutil.rmtree(guest)


def share_runtime_assets(cli: Path, engine: Path):
    """Replace identical immutable engine assets with relative links to the CLI copy.

    Keep executable wrappers and build provenance in their original locations;
    only guest archives, disk seeds and library files can be shared. Compare
    bytes and permissions, never just a version label or file name.
    """
    if (cli.is_symlink() or engine.is_symlink() or cli.resolve() == engine.resolve() or
            cli.resolve().parent != engine.resolve().parent):
        raise ValueError('Shared runtimes must be real sibling directories.')
    candidates = []
    for name, entry in _asset_manifest(engine / 'lib').items():
        if entry[0] == 'file':
            candidates.append(Path('lib') / name)
    candidates.extend(Path(name) for name in (
        'agent-rootfs.tar.zst', 'agent-rootfs.tar.gz', 'agent-rootfs.tar',
        'storage-template.ext4', 'storage-template.ext4.zst',
        'overlay-template.ext4', 'overlay-template.ext4.zst'))
    saved = 0
    for relative in candidates:
        source, destination = cli / relative, engine / relative
        if (source.is_symlink() or destination.is_symlink() or
                not source.is_file() or not destination.is_file()):
            continue
        if _asset_manifest(source) != _asset_manifest(destination):
            continue
        size = destination.stat().st_size
        mode = stat.S_IMODE(destination.parent.stat().st_mode)
        destination.parent.chmod(mode | stat.S_IWUSR)
        try:
            destination.unlink()
            destination.symlink_to(os.path.relpath(source, destination.parent))
        finally:
            destination.parent.chmod(mode)
        saved += size
    return saved


def pair_cli_engine(cli: Path, engine: Path):
    """Use the verified engine paired with Studio for SDK-internal helpers.

    The SDK implements its own machine CLI; engine helpers such as image seeding
    cannot re-execute it with engine-only flags. Keep the original relocatable
    launcher and select its matching engine before handing off to the binary.
    """
    launcher = cli / 'smol'
    if launcher.is_symlink() or not launcher.is_file() or not (engine / 'smolvm').is_file():
        raise ValueError('Studio needs real CLI and engine launchers before pairing them.')
    if engine.resolve() != (cli.parent / 'engine').resolve():
        raise ValueError('The paired engine must be in Studio’s sibling engine directory.')
    text = launcher.read_text()
    handoff = 'exec "$SMOL_BIN" "$@"'
    if text.splitlines().count(handoff) != 1 or 'SCRIPT_DIR=' not in text:
        raise ValueError('Unrecognized Smol CLI launcher; cannot pair its internal engine.')
    text = text.replace(handoff, 'export SMOLVM_BOOT_BINARY="$SCRIPT_DIR/../engine/smolvm"\n' + handoff)
    launcher.write_text(text)


def select_guest_archive(runtime: Path, launcher_name: str, handoff: str):
    """Let startup select Studio's guest before smolvm relocates its data directory."""
    archive = next((name for name in ('agent-rootfs.tar.zst', 'agent-rootfs.tar.gz', 'agent-rootfs.tar')
                    if (runtime / name).is_file()), None)
    if archive is None:
        raise ValueError(f'Missing bundled guest archive in {runtime.name}')
    launcher = runtime / launcher_name
    text = launcher.read_text()
    if launcher.is_symlink() or text.splitlines().count(handoff) != 1 or 'SCRIPT_DIR=' not in text:
        raise ValueError(f'Unrecognized {launcher_name} launcher')
    setup = ('if [ -z "${SMOLVM_AGENT_ROOTFS:-}" ] && [ -z "${SMOLVM_AGENT_ROOTFS_TAR:-}" ]; then\n'
             f'    export SMOLVM_AGENT_ROOTFS_TAR="$SCRIPT_DIR/{archive}"\nfi\n')
    launcher.write_text(text.replace(handoff, setup + handoff))


def seal_runtime(root: Path):
    """Force runtime disk-template expansion to use its existing user-cache fallback.

    Never follow guest filesystem symlinks: their absolute targets belong to
    the guest, not to the host running the packager.
    """
    if root.is_symlink() or not root.is_dir():
        raise ValueError('A runtime bundle must be a real directory.')
    for directory, subdirectories, files in os.walk(root, topdown=False, followlinks=False):
        for name in files + subdirectories:
            path = Path(directory) / name
            if not path.is_symlink():
                path.chmod(stat.S_IMODE(path.stat().st_mode) & ~0o222)
    root.chmod(stat.S_IMODE(root.stat().st_mode) & ~0o222)
