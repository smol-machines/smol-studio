import json
import os
from pathlib import Path
import plistlib
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import release_macos as release

IDENTITY = 'A' * 40
TEAM = 'ABCDEFGHIJ'


def result(stdout=b'', stderr=b''):
    return subprocess.CompletedProcess([], 0, stdout, stderr)


class DistributionTests(unittest.TestCase):
    def test_signing_failure_restores_sealed_modes_and_requires_vm_entitlements(self):
        with tempfile.TemporaryDirectory() as directory:
            app = Path(directory) / 'Smol Studio.app'
            paths = [app / 'Contents/MacOS/smol-studio', *(app / name for name in release.VM_BINARIES)]
            for path in paths:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(bytes.fromhex('cffaedfe') + b'owned fixture')
                path.chmod(0o555)
                path.parent.chmod(0o555)
            modes = {path: stat.S_IMODE(path.stat().st_mode) for path in paths + [p.parent for p in paths]}
            def missing(args):
                if '--entitlements' in args:
                    return result(plistlib.dumps({}))
                self.fail('Signing must not start when VM entitlements are missing')
            try:
                with self.assertRaisesRegex(ValueError, 'hypervisor entitlement'):
                    release.sign_app(app, IDENTITY, TEAM, missing)
                def failed(args):
                    if '--entitlements' in args:
                        return result(plistlib.dumps({'com.apple.security.hypervisor': True}))
                    raise subprocess.CalledProcessError(1, args)
                with self.assertRaises(subprocess.CalledProcessError):
                    release.sign_app(app, IDENTITY, TEAM, failed)
                self.assertEqual(modes, {p: stat.S_IMODE(p.stat().st_mode) for p in modes})
            finally:
                release.remove_stage(app)

    def test_only_the_requested_valid_application_certificate_and_team_are_accepted(self):
        for name in ['Apple Development: Person (ABCDEFGHIJ)',
                     'Developer ID Installer: Person (ABCDEFGHIJ)',
                     'Developer ID Application: Person (ZZZZZZZZZZ)']:
            with self.subTest(name=name), self.assertRaises(ValueError):
                release.identity_available(IDENTITY, TEAM, lambda _: result(
                    f'  1) {IDENTITY} "{name}"\n'.encode()))
        release.identity_available(IDENTITY.lower(), TEAM, lambda _: result(
            f'  1) {IDENTITY} "Developer ID Application: Person ({TEAM})"\n'.encode()))
        for identity in ['-', 'Developer ID Application: Person', 'a' * 39]:
            with self.assertRaises(ValueError):
                release.identity_available(identity, TEAM, lambda _: self.fail('No tool should run'))

    def test_release_verification_rejects_ad_hoc_wrong_team_and_missing_hardening(self):
        def check(metadata):
            return lambda args: result(stderr=metadata) if '-d' in args else result()
        for metadata in [b'Signature=adhoc\n',
                         b'Authority=Developer ID Application: Person\nTeamIdentifier=OTHER\nflags=0x10000(runtime)\n',
                         b'Authority=Developer ID Application: Person\nTeamIdentifier=ABCDEFGHIJ\n']:
            with self.assertRaises(ValueError):
                release.verify_identity(Path('app'), TEAM, True, check(metadata))
        release.verify_identity(Path('app'), TEAM, True, check(
            b'Authority=Developer ID Application: Person\nTeamIdentifier=ABCDEFGHIJ\nflags=0x10000(runtime)\n'))
        self.assertTrue(release.hardened_runtime('flags=0x10002(adhoc,runtime)'))
        self.assertFalse(release.hardened_runtime('flags=0x2(adhoc)'))

    def test_debug_entitlements_are_rejected(self):
        with self.assertRaises(ValueError):
            release.entitlements(Path('app'), lambda _: result(plistlib.dumps(
                {'com.apple.security.get-task-allow': True})))

    def test_code_inventory_rejects_external_links_and_unplanned_nested_bundles(self):
        with tempfile.TemporaryDirectory() as directory:
            app = Path(directory) / 'Smol Studio.app'
            app.mkdir()
            try:
                (app / 'escape').symlink_to(Path(directory))
            except OSError:
                self.skipTest('Host does not allow symlinks')
            with self.assertRaisesRegex(ValueError, 'external symlink'):
                release.code_files(app)
            (app / 'escape').unlink()
            (app / 'nested.app').mkdir()
            with self.assertRaisesRegex(ValueError, 'explicit signing plan'):
                release.code_files(app)

    def test_missing_identity_stops_before_copying_or_creating_output(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            app = root / 'Smol Studio.app'
            app.mkdir()
            with patch.object(release.sys, 'platform', 'darwin'):
                with self.assertRaises(ValueError):
                    release.release(app, root / 'release', IDENTITY, TEAM, 'profile',
                                    lambda args: result(b'0 valid identities found'))
            self.assertEqual(sorted(p.name for p in root.iterdir()), ['Smol Studio.app'])


@unittest.skipUnless(sys.platform == 'darwin', 'requires native codesign, clang and hdiutil')
class NativeDistributionTests(unittest.TestCase):
    def test_hardened_nested_code_modes_entitlements_and_disk_image_round_trip(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            app = root / 'Smol Studio.app'
            paths = [app / 'Contents/MacOS/smol-studio',
                     *(app / name for name in release.VM_BINARIES)]
            source = root / 'main.c'
            source.write_text('int main(void) { return 0; }\n')
            compiled = root / 'compiled'
            release.run(['clang', source, '-o', compiled])
            entitlements = root / 'entitlements.plist'
            vm_entitlements = {'com.apple.security.hypervisor': True,
                               'com.apple.security.cs.allow-jit': True,
                               'com.apple.security.cs.disable-library-validation': True}
            entitlements.write_bytes(plistlib.dumps(vm_entitlements))
            for index, path in enumerate(paths):
                path.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(compiled, path)
                command = ['codesign', '--force', '--sign', '-']
                if index:
                    command += ['--entitlements', entitlements]
                release.run([*command, path])
            (app / 'Contents/Info.plist').write_bytes(plistlib.dumps({
                'CFBundleIdentifier': 'com.smolmachines.studio', 'CFBundleExecutable': 'smol-studio',
                'CFBundlePackageType': 'APPL', 'CFBundleShortVersionString': '0.1.0',
                'LSMinimumSystemVersion': '99.0'}))
            tools = app / 'Contents/Resources/docker'
            destinations = ['bin/docker', 'cli-plugins/docker-compose']
            for destination in destinations:
                (tools / destination).parent.mkdir(parents=True)
                shutil.copy2(compiled, tools / destination)
            unsigned = release.digest(compiled)
            (tools / 'manifest.json').write_text(json.dumps({'schema': 1, 'artifacts': [
                {'destination': destination, 'installed_sha256': unsigned} for destination in destinations]}))
            release.run(['codesign', '--force', '--sign', '-', app])
            for path in paths[1:]:
                path.chmod(0o555)
                path.parent.chmod(0o555)

            def local_codesign(args, **kwargs):
                # Exercise actual Apple signing with an ad-hoc test identity;
                # this deliberately does not claim Developer ID/notary proof.
                args = [str(arg) for arg in args]
                args = ['--timestamp=none' if arg == '--timestamp' else arg for arg in args]
                return release.run(args, **kwargs)

            def verify_local(path, team, hardened, execute):
                release.run(['codesign', '--verify', '--strict', path])
                details = release.run(['codesign', '-d', '--verbose=4', path]).stderr
                if hardened:
                    self.assertTrue(release.hardened_runtime(details.decode()))

            try:
                with patch.object(release, 'verify_identity', verify_local):
                    release.sign_app(app, '-', TEAM, local_codesign)
                for path in paths[1:]:
                    self.assertEqual(release.entitlements(path), vm_entitlements)
                    self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o555)
                    self.assertEqual(stat.S_IMODE(path.parent.stat().st_mode), 0o555)
                    release.run([path])
                # Studio refuses a bundled tool whose hash differs from the manifest's.
                manifest = json.loads((tools / 'manifest.json').read_text())
                self.assertEqual(manifest, {'schema': 1, 'artifacts': [
                    {'destination': destination, 'installed_sha256': release.digest(tools / destination)}
                    for destination in destinations]})
                self.assertNotIn(unsigned, [item['installed_sha256'] for item in manifest['artifacts']])
                self.assertIn(release.architecture(app), ('arm64', 'x86_64', 'universal'))
                contents = root / 'image-contents'
                contents.mkdir()
                release.run(['ditto', app, contents / app.name])
                image = root / 'fixture.dmg'
                release.create_image(contents, image)
                release.verify_image(image, app, root)
                release.remove_stage(contents)
                calls = []
                submission = '12345678-1234-1234-1234-123456789abc'
                def interrupted_notary(args, **kwargs):
                    calls.append([str(arg) for arg in args])
                    if 'notarytool' in args:
                        # The app's own notarization (the first wait) goes through; the
                        # disk image's first wait times out and is resumed.
                        if 'wait' in args and sum('wait' in call for call in calls) == 2:
                            raise subprocess.TimeoutExpired(args, 1250)
                        return result(json.dumps({'id': submission, 'status': 'Accepted'}).encode())
                    if 'stapler' in args or 'spctl' in args:
                        return result()
                    return local_codesign(args, **kwargs)
                output = root / 'release'
                # Apple credentials/notary/ticket/Gatekeeper are mocked here;
                # actual signing, images, filesystem state and publication run
                # natively, including recovery after a timed-out wait.
                with patch.object(release, 'verify_identity', verify_local), patch.object(release, 'identity_available'):
                    with self.assertRaises(subprocess.TimeoutExpired):
                        release.release(app, output, '-', TEAM, 'fixture', interrupted_notary)
                    self.assertFalse(output.exists())
                    work, = root.glob('.studio-distribution-*')
                    artifact = release.resume(work, 'fixture', interrupted_notary)
                    self.assertTrue(artifact.is_file())
                    # The app and the disk image are each submitted once.
                    self.assertEqual(sum('submit' in call for call in calls), 2)
                    self.assertEqual(sum('wait' in call for call in calls), 3)
                    self.assertTrue(any('stapler' in call and 'staple' in call and call[-1].endswith('.app')
                                        for call in calls), 'the app itself is stapled')
                    self.assertEqual(release.resume(work, 'fixture', interrupted_notary), artifact)
            finally:
                release.remove_stage(app)


if __name__ == '__main__':
    unittest.main()
