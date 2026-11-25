import os
import io
from contextlib import contextmanager
from pathlib import Path
import plistlib
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from runtime_bundle import validate_gpu_assets, archive_guest_rootfs, pair_cli_engine, select_guest_archive, seal_runtime, share_runtime_assets, validate_disk_templates, validate_matching_runtimes, validate_studio_capabilities, extract_runtime_tar, verify_macos_archive


class CapabilitiesTests(unittest.TestCase):
    def test_gpu_install_checks_guest_driver_and_macos_libraries(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            drivers = root / 'agent-rootfs/usr/local/lib/smolvm-vulkan'
            (drivers / 'loader').mkdir(parents=True)
            for name in ('loader/libvulkan.so.1', 'libvulkan_virtio.so', 'virtio_icd.json'):
                (drivers / name).write_bytes(b'guest')
            archive_guest_rootfs(root)
            validate_gpu_assets(root, 'linux')
            with self.assertRaisesRegex(ValueError, 'macOS GPU library'):
                validate_gpu_assets(root, 'darwin')
            (root / 'agent-rootfs').mkdir()
            archive_guest_rootfs(root)
            with self.assertRaisesRegex(ValueError, 'guest Vulkan asset'):
                validate_gpu_assets(root, 'linux')

    def test_matching_bundle_probes_commands_without_booting_a_machine(self):
        with patch('runtime_bundle.subprocess.run', return_value=subprocess.CompletedProcess([], 0)) as run:
            validate_studio_capabilities(Path('/bundle/runtime'), Path('/bundle/engine'))
            self.assertEqual([call.args[0][1:] for call in run.call_args_list],
                             [['kubernetes', '--help'], ['machine', 'image-feed', '--help'],
                              ['machine', 'ssh-config', '--help'], ['machine', 'ssh-config', '--help'],
                              ['machine', 'ls', '--local', '--json', '--watch', '--name',
                               'studio-capability-probe', '--help'],
                              ['machine', 'checkpoint-requirements', '--local', '--name',
                               'studio-capability-probe', '--help'],
                              ['machine', 'checkpoint-requirements', '--name',
                               'studio-capability-probe', '--help'], ['machine', 'stop', '--force', '--pid', '2', '--help']] +
                             ([['engine', 'files', '--socket', 'studio-probe.sock', '--container',
                                'studio-probe', 'list', '/', '--json', '--help']] +
                              [['machine', 'create', '--gpu', '--gpu-vram', '512', '--help']] * 2
                              if os.name == 'posix' else []) + [['_boot-vm-owned', '--help']] * 2)

    def test_boot_protocol_must_match_the_engine(self):
        def probe(args, **kwargs):
            if args[1] == '_boot-vm-owned':
                return subprocess.CompletedProcess(args, 0 if 'engine' in args[0] else 2)
            return subprocess.CompletedProcess(args, 0)
        with patch('runtime_bundle.subprocess.run', side_effect=probe):
            with self.assertRaisesRegex(ValueError, 'owned VM boot'):
                validate_studio_capabilities(Path('/bundle/runtime'), Path('/bundle/engine'))

    def test_missing_cli_or_engine_capability_rejects_the_bundle(self):
        for codes in [[0] * index + [2] for index in range(11 if os.name == 'posix' else 8)]:
            results = [subprocess.CompletedProcess([], code) for code in codes]
            with patch('runtime_bundle.subprocess.run', side_effect=results):
                with self.assertRaisesRegex(ValueError, 'bundled runtime lacks'):
                    validate_studio_capabilities(Path('/bundle/runtime'), Path('/bundle/engine'))

    @unittest.skipUnless(os.name == 'posix', 'executes the Unix distribution launcher')
    def test_old_offload_runtimes_are_rejected_without_running_a_workload(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cli, engine = root / 'runtime', root / 'engine'
            cli.mkdir(); engine.mkdir()
            for missing in ['cli', 'engine', None]:
                for kind, executable in [('cli', cli / 'smol'), ('engine', engine / 'smolvm')]:
                    executable.write_text('''#!/bin/sh
for argument in "$@"; do last="$argument"; done
[ "$last" = --help ] || exit 99
''' + ('[ "$2" != checkpoint-requirements ] || exit 2\n' if missing == kind else '') + 'exit 0\n')
                    executable.chmod(0o755)
                if missing is None:
                    validate_studio_capabilities(cli, engine)
                else:
                    capability = ('cloud move compatibility checks' if missing == 'cli'
                                  else 'checkpoint reader requirements')
                    with self.assertRaisesRegex(ValueError, capability):
                        validate_studio_capabilities(cli, engine)


@contextmanager
def writable_cleanup(root):
    # Python 3.9 on macOS cannot reliably remove sealed directories itself.
    try:
        yield
    finally:
        for directory, subdirectories, files in os.walk(root, followlinks=False):
            for path in [Path(directory)] + [Path(directory) / name for name in subdirectories + files]:
                if not path.is_symlink():
                    path.chmod(stat.S_IMODE(path.stat().st_mode) | stat.S_IWUSR)


class PairedEngineTests(unittest.TestCase):
    @unittest.skipUnless(os.name == 'posix', 'executes the Unix launcher')
    def test_launcher_selects_relocated_archive_and_respects_overrides(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / 'engine with spaces'
            root.mkdir()
            handoff = 'exec "$SCRIPT_DIR/tool" "$@"'
            launcher = root / 'smolvm'
            launcher.write_text('#!/bin/sh\nSCRIPT_DIR="${0%/*}"\n' + handoff + '\n')
            launcher.chmod(0o755)
            tool = root / 'tool'
            tool.write_text('#!/bin/sh\nprintf "%s" "${SMOLVM_AGENT_ROOTFS_TAR:-}"\n')
            tool.chmod(0o755)
            (root / 'agent-rootfs.tar.gz').touch()
            select_guest_archive(root, 'smolvm', handoff)
            moved = root.rename(root.with_name('moved engine'))
            for env, expected in [({}, str(moved / 'agent-rootfs.tar.gz')),
                                  ({'SMOLVM_AGENT_ROOTFS_TAR': '/explicit.tar'}, '/explicit.tar'),
                                  ({'SMOLVM_AGENT_ROOTFS': '/explicit-dir'}, '')]:
                result = subprocess.check_output([moved / 'smolvm'], env=env, text=True)
                self.assertEqual(result, expected)

    @unittest.skipUnless(os.name == 'posix', 'executes the Unix distribution launcher')
    def test_relocated_launcher_selects_paired_engine_and_preserves_arguments_and_status(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / 'bundle'; cli = root / 'runtime'; engine = root / 'engine'
            cli.mkdir(parents=True); engine.mkdir()
            launcher = cli / 'smol'
            launcher.write_text('''#!/bin/sh
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
SMOL_BIN="$SCRIPT_DIR/smol-bin"
exec "$SMOL_BIN" "$@"
''')
            launcher.chmod(0o755)
            (cli / 'smol-bin').write_text('''#!/bin/sh
printf '%s\\n' "$SMOLVM_BOOT_BINARY" "$@"
exit 7
''')
            (cli / 'smol-bin').chmod(0o755)
            (engine / 'smolvm').write_text('#!/bin/sh\nexit 0\n')
            pair_cli_engine(cli, engine)
            moved = Path(temporary) / 'relocated bundle with spaces'; root.rename(moved)
            result = subprocess.run([moved / 'runtime/smol', 'machine', 'name with spaces'],
                                    env={**os.environ, 'SMOLVM_BOOT_BINARY': '/wrong/engine'},
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 7)
            lines = result.stdout.splitlines()
            self.assertEqual(Path(lines[0]).resolve(), (moved / 'engine/smolvm').resolve())
            self.assertEqual(lines[1:], ['machine', 'name with spaces'])

    def test_unrecognized_or_missing_pair_fails_without_changing_launcher(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary); cli = root / 'runtime'; engine = root / 'engine'
            cli.mkdir(); engine.mkdir(); launcher = cli / 'smol'
            original = '#!/bin/sh\nexec unknown "$@"\n'; launcher.write_text(original)
            with self.assertRaises(ValueError): pair_cli_engine(cli, engine)
            (engine / 'smolvm').write_text('engine')
            with self.assertRaisesRegex(ValueError, 'Unrecognized'): pair_cli_engine(cli, engine)
            self.assertEqual(launcher.read_text(), original)


class DiskTemplateTests(unittest.TestCase):
    def test_complete_plain_or_compressed_pair_is_accepted(self):
        for suffix in ('', '.zst'):
            with self.subTest(suffix=suffix), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                for name in ('storage-template.ext4', 'overlay-template.ext4'):
                    (root / (name + suffix)).write_bytes(b'template')
                validate_disk_templates(root)

    def test_missing_or_empty_asset_rejects_runtime_bundle(self):
        for name in ('storage-template.ext4', 'overlay-template.ext4'):
            for empty in (False, True):
                with self.subTest(name=name, empty=empty), tempfile.TemporaryDirectory() as temporary:
                    root = Path(temporary)
                    for other in ('storage-template.ext4', 'overlay-template.ext4'):
                        if other != name:
                            (root / (other + '.zst')).write_bytes(b'template')
                    if empty:
                        (root / (name + '.zst')).touch()
                    with self.assertRaisesRegex(ValueError, name):
                        validate_disk_templates(root)


class RuntimeArchiveTests(unittest.TestCase):
    @unittest.skipUnless(os.name == 'posix', 'requires POSIX permissions')
    def test_guest_permissions_survive_extraction_and_sealed_packaging(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / 'runtime.tar'
            directories = {'tmp': 0o1777, 'var/tmp': 0o1777, 'private': 0o700}
            files = {'private/config': 0o600, 'group-config': 0o640,
                     'read-only': 0o444, 'setuid-tool': 0o4755}
            with tarfile.open(source, 'w') as archive:
                for name, mode in directories.items():
                    item = tarfile.TarInfo('./runtime/agent-rootfs/' + name)
                    item.type = tarfile.DIRTYPE
                    item.mode = mode
                    archive.addfile(item)
                for name, mode in files.items():
                    item = tarfile.TarInfo('./runtime/agent-rootfs/' + name)
                    item.mode = mode
                    item.size = 7
                    archive.addfile(item, io.BytesIO(b'fixture'))
                host = tarfile.TarInfo('./runtime/host-tool')
                host.mode = 0o4777
                host.size = 4
                archive.addfile(host, io.BytesIO(b'host'))
            extracted = root / 'extracted'
            extract_runtime_tar(source, extracted)
            runtime = extracted / 'runtime'
            for name, mode in (directories | files).items():
                with self.subTest(stage='extracted', name=name):
                    self.assertEqual(stat.S_IMODE((runtime / 'agent-rootfs' / name).stat().st_mode), mode)
            self.assertEqual(stat.S_IMODE((runtime / 'host-tool').stat().st_mode), 0o755)
            archive_guest_rootfs(runtime)
            seal_runtime(runtime)
            with tarfile.open(runtime / 'agent-rootfs.tar.gz') as archive:
                for name, mode in (directories | files).items():
                    with self.subTest(stage='packaged', name=name):
                        self.assertEqual(archive.getmember('./' + name).mode, mode)

    def metadata(self):
        return (struct.pack('>II16sH', 0x00051607, 0x00020000, bytes(16), 2)
                + struct.pack('>III', 9, 50, 32) + struct.pack('>III', 2, 82, 0) + bytes(32))

    def test_only_valid_host_metadata_is_omitted(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / 'runtime.tar'
            files = {'smol': b'host executable', '._smol': self.metadata(),
                     'notes': b'host notes', '._notes': b'ordinary dotfile',
                     'invalid': b'host file', '._invalid': self.metadata()[:40],
                     '._orphan': self.metadata(),
                     'agent-rootfs/file': b'guest file',
                     'agent-rootfs/._file': self.metadata()}
            with tarfile.open(source, 'w') as archive:
                for name, contents in files.items():
                    item = tarfile.TarInfo('./runtime/' + name)
                    item.size = len(contents)
                    archive.addfile(item, io.BytesIO(contents))
            extracted = root / 'extracted'
            extract_runtime_tar(source, extracted)
            for name, contents in files.items():
                path = extracted / 'runtime' / name
                if name == '._smol':
                    self.assertFalse(path.exists())
                else:
                    self.assertEqual(path.read_bytes(), contents)

    @unittest.skipUnless(os.name == 'posix', 'requires symlinks')
    def test_guest_absolute_links_are_kept_but_never_used_for_extraction(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            outside = root / 'outside'
            outside.mkdir()
            (outside / 'kept').write_bytes(b'original')
            source = root / 'runtime.tar'
            with tarfile.open(source, 'w') as archive:
                link = tarfile.TarInfo('runtime/agent-rootfs/link')
                link.type = tarfile.SYMTYPE
                link.linkname = str(outside)
                archive.addfile(link)
                payload = tarfile.TarInfo('runtime/agent-rootfs/link/kept')
                payload.size = 7
                archive.addfile(payload, io.BytesIO(b'changed'))
            with self.assertRaises(tarfile.FilterError):
                extract_runtime_tar(source, root / 'extracted')
            self.assertEqual((outside / 'kept').read_bytes(), b'original')
            self.assertEqual(os.readlink(root / 'extracted/runtime/agent-rootfs/link'), str(outside))

    def test_host_traversal_is_still_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / 'runtime.tar'
            with tarfile.open(source, 'w') as archive:
                item = tarfile.TarInfo('../escaped')
                item.size = 1
                archive.addfile(item, io.BytesIO(b'x'))
            with self.assertRaises(tarfile.FilterError):
                extract_runtime_tar(source, root / 'extracted')
            self.assertFalse((root / 'escaped').exists())

    @unittest.skipUnless(sys.platform == 'darwin', 'requires native tar, ditto and codesign')
    def test_native_appledouble_archive_keeps_resource_seal_after_extraction(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            runtime = root / 'source/runtime'
            runtime.mkdir(parents=True)
            payload = runtime / 'payload'
            payload.write_bytes(b'host payload')
            subprocess.run(['xattr', '-w', 'com.smolmachines.archive-fixture', 'metadata', str(payload)], check=True)
            source = root / 'runtime.tar'
            environment = {key: value for key, value in os.environ.items() if key != 'COPYFILE_DISABLE'}
            subprocess.run(['tar', '-cf', str(source), '-C', str(runtime.parent), 'runtime'], check=True, env=environment)
            with tarfile.open(source) as archive:
                self.assertTrue(any('/._' in member.name for member in archive))
            for filtered in (False, True):
                parent = root / ('fixed' if filtered else 'baseline')
                app = parent / 'Fixture.app'
                contents = app / 'Contents'
                binaries = contents / 'MacOS'
                binaries.mkdir(parents=True)
                shutil.copyfile('/usr/bin/true', binaries / 'fixture')
                (binaries / 'fixture').chmod(0o755)
                with (contents / 'Info.plist').open('wb') as output:
                    plistlib.dump({'CFBundleIdentifier': 'com.smolmachines.archive-fixture',
                                  'CFBundleExecutable': 'fixture', 'CFBundlePackageType': 'APPL'}, output)
                resources = contents / 'Resources'
                resources.mkdir()
                if filtered:
                    extract_runtime_tar(source, resources)
                else:
                    with tarfile.open(source) as archive:
                        archive.extractall(resources, filter='data')
                subprocess.run(['codesign', '--force', '--sign', '-', str(app)], check=True, capture_output=True)
                subprocess.run(['codesign', '--verify', '--deep', '--strict', str(app)], check=True, capture_output=True)
                shipped = root / (parent.name + '.zip')
                subprocess.run(['ditto', '-c', '-k', '--sequesterRsrc', '--keepParent', str(parent), str(shipped)], check=True)
                restored = root / (parent.name + '-extracted')
                if filtered:
                    verify_macos_archive(shipped, app, restored)
                else:
                    with self.assertRaisesRegex(ValueError, 'archive changed'):
                        verify_macos_archive(shipped, app, restored)
                    result = subprocess.run(['codesign', '--verify', '--deep', '--strict',
                                             str(restored / parent.name / app.name)], capture_output=True)
                    self.assertNotEqual(result.returncode, 0)


@unittest.skipUnless(os.name == 'posix', 'requires relative symlinks')
class SharedRuntimeTests(unittest.TestCase):
    def pair(self, root):
        cli, engine = root / 'runtime', root / 'engine'
        for directory in (cli, engine):
            (directory / 'lib').mkdir(parents=True)
            (directory / 'lib/vmm').write_bytes(b'VMM')
            (directory / 'lib/alias').symlink_to('vmm')
            (directory / 'agent-rootfs.tar.gz').write_bytes(b'guest')
            (directory / 'storage-template.ext4.zst').write_bytes(b'seed')
            (directory / 'build-provenance.json').write_bytes(b'provenance')
        return cli, engine

    def test_shared_assets_survive_sealing_and_relocation(self):
        with tempfile.TemporaryDirectory() as temporary, writable_cleanup(temporary):
            root = Path(temporary) / 'original'
            cli, engine = self.pair(root)
            seal_runtime(cli)
            seal_runtime(engine)
            saved = share_runtime_assets(cli, engine)
            self.assertEqual(saved, len(b'VMMguestseed'))
            seal_runtime(engine)
            relocated = Path(temporary) / 'relocated'
            root.rename(relocated)
            for name, data in [('lib/vmm', b'VMM'), ('agent-rootfs.tar.gz', b'guest'),
                               ('storage-template.ext4.zst', b'seed')]:
                path = relocated / 'engine' / name
                self.assertTrue(path.is_symlink())
                self.assertFalse(os.path.isabs(os.readlink(path)))
                self.assertEqual(path.read_bytes(), data)
                self.assertFalse(path.stat().st_mode & 0o222)
            self.assertEqual((relocated / 'engine/lib/alias').read_bytes(), b'VMM')
            self.assertFalse((relocated / 'engine/build-provenance.json').is_symlink())
            self.assertFalse((relocated / 'engine/lib').stat().st_mode & 0o222)

    def test_different_bytes_modes_and_existing_links_are_not_replaced(self):
        with tempfile.TemporaryDirectory() as temporary:
            cli, engine = self.pair(Path(temporary))
            (engine / 'lib/vmm').write_bytes(b'other VMM')
            (engine / 'agent-rootfs.tar.gz').chmod(0o400)
            (engine / 'storage-template.ext4.zst').unlink()
            (engine / 'storage-template.ext4.zst').symlink_to('../runtime/storage-template.ext4.zst')
            self.assertEqual(share_runtime_assets(cli, engine), 0)
            self.assertEqual((engine / 'lib/vmm').read_bytes(), b'other VMM')
            self.assertFalse((engine / 'agent-rootfs.tar.gz').is_symlink())
            self.assertEqual(os.readlink(engine / 'lib/alias'), 'vmm')
            with self.assertRaises(ValueError):
                share_runtime_assets(cli, cli)

    def test_identical_guest_trees_produce_identical_archives(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            guest = root / 'runtime/agent-rootfs'
            guest.mkdir(parents=True)
            (guest / 'init').write_bytes(b'guest executable')
            (guest / 'sh').symlink_to('/bin/busybox')
            shutil.copytree(guest, root / 'engine/agent-rootfs', symlinks=True)
            for directory in ('runtime', 'engine'):
                archive_guest_rootfs(root / directory)
            left = (root / 'runtime/agent-rootfs.tar.gz').read_bytes()
            self.assertEqual(left[4:8], bytes(4), 'gzip must not encode packaging time')
            self.assertEqual(left, (root / 'engine/agent-rootfs.tar.gz').read_bytes())


class MatchingRuntimeTests(unittest.TestCase):
    def pair(self, root):
        cli, engine = root / 'cli', root / 'engine'
        for directory in (cli, engine):
            (directory / 'lib').mkdir(parents=True)
            (directory / 'lib/runtime').write_bytes(b'same VMM')
            (directory / 'agent-rootfs/sbin').mkdir(parents=True)
            (directory / 'agent-rootfs/sbin/agent').write_bytes(b'same protocol')
            for name in ('storage-template.ext4.zst', 'overlay-template.ext4.zst'):
                (directory / name).write_bytes(b'same disk seed')
        return cli, engine

    def test_same_version_assets_must_match_before_packaging(self):
        for asset in ('lib/runtime', 'agent-rootfs/sbin/agent',
                      'storage-template.ext4.zst', 'overlay-template.ext4.zst'):
            with self.subTest(asset=asset), tempfile.TemporaryDirectory() as temporary:
                cli, engine = self.pair(Path(temporary))
                validate_matching_runtimes(cli, engine)
                (cli / asset).write_bytes(b'different build of the same version')
                with self.assertRaisesRegex(ValueError, 'runtime assets differ'):
                    validate_matching_runtimes(cli, engine)

    def test_missing_and_extra_guest_assets_are_rejected(self):
        for extra in (False, True):
            with self.subTest(extra=extra), tempfile.TemporaryDirectory() as temporary:
                cli, engine = self.pair(Path(temporary))
                if extra:
                    (cli / 'agent-rootfs/sbin/extra').write_bytes(b'new helper')
                else:
                    (cli / 'agent-rootfs/sbin/agent').unlink()
                with self.assertRaisesRegex(ValueError, 'agent-rootfs'):
                    validate_matching_runtimes(cli, engine)

    def test_archived_guests_are_compared_without_extraction(self):
        with tempfile.TemporaryDirectory() as temporary:
            cli, engine = self.pair(Path(temporary))
            for directory in (cli, engine):
                shutil.rmtree(directory / 'agent-rootfs')
                (directory / 'agent-rootfs.tar.gz').write_bytes(b'identical archive')
            validate_matching_runtimes(cli, engine)
            (cli / 'agent-rootfs.tar.gz').write_bytes(b'older archive')
            with self.assertRaisesRegex(ValueError, 'agent-rootfs'):
                validate_matching_runtimes(cli, engine)

    @unittest.skipUnless(os.name == 'posix', 'requires POSIX links and modes')
    def test_guest_links_and_permissions_match_without_following_host_paths(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cli, engine = self.pair(root)
            outside = root / 'host-file'
            outside.write_bytes(b'host data')
            for directory in (cli, engine):
                (directory / 'agent-rootfs/host-link').symlink_to(outside)
                (directory / 'lib/runtime-link').symlink_to('runtime')
            validate_matching_runtimes(cli, engine)
            outside.unlink()
            validate_matching_runtimes(cli, engine)
            (cli / 'agent-rootfs/sbin/agent').chmod(0o755)
            with self.assertRaisesRegex(ValueError, 'agent-rootfs'):
                validate_matching_runtimes(cli, engine)
            (cli / 'agent-rootfs/sbin/agent').chmod((engine / 'agent-rootfs/sbin/agent').stat().st_mode)
            (cli / 'agent-rootfs/host-link').unlink()
            (cli / 'agent-rootfs/host-link').symlink_to('/different/guest/path')
            with self.assertRaisesRegex(ValueError, 'agent-rootfs'):
                validate_matching_runtimes(cli, engine)


@unittest.skipUnless(os.name == 'posix', 'macOS bundle permissions require POSIX')
class RuntimeBundleTests(unittest.TestCase):
    def test_guest_archive_preserves_links_and_modes_without_reading_host_targets(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            guest = root / 'agent-rootfs'
            (guest / 'sbin').mkdir(parents=True)
            (guest / 'usr/bin').mkdir(parents=True)
            init = guest / 'sbin/init'
            init.write_bytes(b'guest executable')
            init.chmod(0o755)
            (guest / 'usr/bin/sh').symlink_to('/bin/busybox')
            outside = root / 'host-secret'
            outside.write_bytes(b'must not enter the archive')
            (guest / 'host-link').symlink_to(outside)
            archive_guest_rootfs(root)
            self.assertFalse(guest.exists())
            with tarfile.open(root / 'agent-rootfs.tar.gz') as archive:
                self.assertEqual(archive.extractfile('./sbin/init').read(), b'guest executable')
                self.assertEqual(archive.getmember('./sbin/init').mode & 0o777, 0o755)
                self.assertTrue(archive.getmember('./usr/bin/sh').issym())
                self.assertEqual(archive.getmember('./usr/bin/sh').linkname, '/bin/busybox')
                self.assertTrue(archive.getmember('./host-link').issym())
                self.assertEqual(archive.getmember('./host-link').size, 0)
            self.assertEqual(outside.read_bytes(), b'must not enter the archive')

    def test_archived_sealed_guest_can_be_marked_and_published_by_engine(self):
        with tempfile.TemporaryDirectory() as temporary, writable_cleanup(temporary):
            root = Path(temporary)
            guest = root / 'agent-rootfs'
            (guest / 'sbin').mkdir(parents=True)
            payload = guest / 'sbin/agent'
            payload.write_bytes(b'guest executable')
            payload.chmod(0o555)
            (guest / 'sbin/init').symlink_to('/sbin/agent')
            (guest / 'sbin').chmod(0o555)
            guest.chmod(0o555)
            archive_guest_rootfs(root)
            cache = root / 'cache'
            cache.mkdir()
            staged = cache / '.staged'
            staged.mkdir()
            subprocess.run(['tar', '-xpf', str(root / 'agent-rootfs.tar.gz'), '-C', str(staged)], check=True)
            # Match the engine's cache publication: write its marker before
            # renaming, so the next operation recognizes a complete extraction.
            (staged / '.extracted').write_bytes(b'')
            staged.rename(cache / 'ready')
            ready = cache / 'ready'
            self.assertEqual((ready / 'sbin/agent').read_bytes(), b'guest executable')
            self.assertEqual(stat.S_IMODE((ready / 'sbin/agent').stat().st_mode), 0o555)
            self.assertEqual(stat.S_IMODE((ready / 'sbin').stat().st_mode), 0o555)
            self.assertEqual(os.readlink(ready / 'sbin/init'), '/sbin/agent')
            self.assertTrue((ready / '.extracted').is_file())

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS codesign')
    def test_signed_bundle_with_guest_links_passes_strict_verification(self):
        with tempfile.TemporaryDirectory() as temporary, writable_cleanup(temporary):
            app = Path(temporary) / 'Fixture.app'
            contents = app / 'Contents'
            binaries = contents / 'MacOS'
            binaries.mkdir(parents=True)
            shutil.copyfile('/usr/bin/true', binaries / 'fixture')
            (binaries / 'fixture').chmod(0o755)
            with (contents / 'Info.plist').open('wb') as output:
                plistlib.dump({'CFBundleIdentifier': 'com.smolmachines.bundle-fixture',
                              'CFBundleExecutable': 'fixture', 'CFBundlePackageType': 'APPL'}, output)
            runtime = contents / 'Resources/runtime'
            guest = runtime / 'agent-rootfs'
            (guest / 'sbin').mkdir(parents=True)
            (guest / 'sbin/init').symlink_to('/bin/busybox')
            subprocess.run(['codesign', '--force', '--sign', '-', str(app)], check=True, capture_output=True)
            before = subprocess.run(['codesign', '--verify', '--deep', '--strict', str(app)], capture_output=True)
            self.assertNotEqual(before.returncode, 0, 'An exposed guest symlink must fail strict verification')
            archive_guest_rootfs(runtime)
            seal_runtime(runtime)
            subprocess.run(['codesign', '--force', '--sign', '-', str(app)], check=True, capture_output=True)
            subprocess.run(['codesign', '--verify', '--deep', '--strict', str(app)], check=True, capture_output=True)

    def test_signed_resources_remain_readable_and_executable_but_not_writable(self):
        with tempfile.TemporaryDirectory() as temporary, writable_cleanup(temporary):
            root = Path(temporary) / 'engine'
            root.mkdir()
            executable = root / 'smolvm'
            executable.write_text('#!/bin/sh\nexit 0\n')
            executable.chmod(0o755)
            nested = root / 'runtime'
            nested.mkdir()
            template = nested / 'storage-template.ext4.zst'
            template.write_bytes(b'compressed fixture')
            seal_runtime(root)
            self.assertTrue(os.access(executable, os.X_OK))
            self.assertEqual(template.read_bytes(), b'compressed fixture')
            self.assertEqual(stat.S_IMODE(root.stat().st_mode) & 0o222, 0)
            self.assertEqual(stat.S_IMODE(nested.stat().st_mode) & 0o222, 0)
            if os.geteuid() != 0:
                with self.assertRaises(PermissionError):
                    (root / 'storage-template.ext4').write_bytes(b'expanded')
                with self.assertRaises(PermissionError):
                    template.write_bytes(b'changed')

    def test_guest_symlinks_do_not_change_host_permissions(self):
        with tempfile.TemporaryDirectory() as temporary, writable_cleanup(temporary):
            base = Path(temporary)
            root = base / 'engine'
            root.mkdir()
            outside = base / 'outside'
            outside.mkdir()
            payload = outside / 'host-file'
            payload.write_bytes(b'untouched')
            directory_mode = outside.stat().st_mode
            file_mode = payload.stat().st_mode
            (root / 'guest-directory').symlink_to(outside, target_is_directory=True)
            (root / 'guest-file').symlink_to(payload)
            (root / 'guest-missing').symlink_to(base / 'missing')
            seal_runtime(root)
            self.assertEqual(outside.stat().st_mode, directory_mode)
            self.assertEqual(payload.stat().st_mode, file_mode)
            self.assertEqual(payload.read_bytes(), b'untouched')


if __name__ == '__main__':
    unittest.main()
