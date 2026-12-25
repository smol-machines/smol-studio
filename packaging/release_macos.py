#!/usr/bin/env python3
"""Sign and notarize an existing Studio app as a drag-to-Applications disk image.

Credentials stay in an existing notarytool keychain profile. No release artifact
is published unless Developer ID, entitlements, notarization and Gatekeeper pass.
"""
import argparse
import ctypes
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import uuid

from runtime_bundle import _asset_manifest
from notarization import accepted, digest, exclusive, save
from macos_compatibility import inspect_bundle

MACHO = {bytes.fromhex(magic) for magic in (
    'feedface', 'cefaedfe', 'feedfacf', 'cffaedfe',
    'cafebabe', 'bebafeca', 'cafebabf', 'bfbafeca')}
VM_BINARIES = ('Contents/Resources/runtime/smol-bin',
               'Contents/Resources/engine/smolvm-bin')


def run(arguments, timeout=120):
    return subprocess.run([str(arg) for arg in arguments], check=True,
                          capture_output=True, timeout=timeout)


def identity_available(identity, team, execute=run):
    if not re.fullmatch(r'[0-9A-Fa-f]{40}', identity) or not re.fullmatch(r'[A-Z0-9]{10}', team):
        raise ValueError('Supply a Developer ID Application certificate SHA-1 and ten-character team ID.')
    result = execute(['security', 'find-identity', '-v', '-p', 'codesigning'])
    identities = re.findall(r'\b([0-9A-Fa-f]{40}) "([^"]+)"', result.stdout.decode())
    if not any(key.lower() == identity.lower() and name.startswith('Developer ID Application: ')
               and name.endswith('(' + team + ')') for key, name in identities):
        raise ValueError('The requested valid Developer ID Application identity is not available.')


def code_files(app):
    app = app.resolve()
    result = []
    for directory, dirs, files in os.walk(app, followlinks=False):
        for name in dirs + files:
            path = Path(directory) / name
            if path.is_symlink():
                if not path.resolve(strict=True).is_relative_to(app):
                    raise ValueError('Application contains an external symlink: ' + str(path))
                continue
            if path.is_dir():
                # Studio currently ships plain CLI tools and libraries. Do not
                # silently sign a future nested bundle in the wrong order.
                if path.suffix in ('.app', '.framework', '.xpc', '.appex'):
                    raise ValueError('Nested code bundle needs an explicit signing plan: ' + str(path))
                continue
            if not path.is_file():
                raise ValueError('Unsupported application file: ' + str(path))
            with path.open('rb') as stream:
                if stream.read(4) in MACHO:
                    result.append(path)
    required = [app / 'Contents/MacOS/smol-studio', *(app / name for name in VM_BINARIES)]
    if not all(path in result for path in required):
        raise ValueError('Studio and both bundled VM executables must be Mach-O files.')
    return sorted(result, key=lambda path: (-len(path.parts), str(path)))


def entitlements(path, execute=run):
    value = execute(['codesign', '-d', '--entitlements', ':-', path]).stdout.strip()
    data = plistlib.loads(value) if value else {}
    if not isinstance(data, dict) or data.get('com.apple.security.get-task-allow'):
        raise ValueError('Development/debug entitlements are not valid for distribution.')
    return data


def hardened_runtime(details):
    flags = re.search(r'\bflags=0x([0-9a-fA-F]+)\b', details)
    return flags is not None and bool(int(flags.group(1), 16) & 0x10000)


def verify_identity(path, team, hardened, execute=run):
    execute(['codesign', '--verify', '--strict', path])
    details = execute(['codesign', '-d', '--verbose=4', path]).stderr.decode()
    if ('\nAuthority=Developer ID Application:' not in '\n' + details
            or 'TeamIdentifier=' + team not in details.splitlines()
            or (hardened and not hardened_runtime(details))):
        raise ValueError('Code lacks the expected Developer ID or hardened runtime: ' + str(path))


def record_signed_tools(app):
    """Signing rewrites the bundled Docker tools, and Studio refuses a tool whose
    hash differs from the one in their manifest."""
    path = app / 'Contents/Resources/docker/manifest.json'
    manifest = json.loads(path.read_text())
    for tool in manifest['artifacts']:
        tool['installed_sha256'] = digest(path.parent / tool['destination'])
    path.write_text(json.dumps(manifest, indent=2) + '\n')


def sign_app(app, identity, team, execute=run):
    """Sign host code inside out while preserving sealed runtime file modes."""
    app = app.resolve()
    files = code_files(app)
    original = {path: entitlements(path, execute) for path in files}
    for name in VM_BINARIES:
        if original[app / name].get('com.apple.security.hypervisor') is not True:
            raise ValueError('Bundled VM executable is missing its hypervisor entitlement.')
    directories = {parent for path in files for parent in path.parents
                   if parent == app or parent.is_relative_to(app)}
    modes = {path: stat.S_IMODE(path.stat().st_mode) for path in directories | set(files)}
    try:
        for path, mode in modes.items():
            path.chmod(mode | stat.S_IWUSR)
        for path in files:
            execute(['codesign', '--force', '--sign', identity, '--timestamp',
                     '--options', 'runtime', '--preserve-metadata=identifier,entitlements',
                     '--generate-entitlement-der', path])
            if entitlements(path, execute) != original[path]:
                raise ValueError('Signing changed executable entitlements: ' + str(path))
            verify_identity(path, team, True, execute)
    finally:
        for path, mode in modes.items():
            path.chmod(mode)
    # The outer signature seals the manifest, so update it first.
    record_signed_tools(app)
    execute(['codesign', '--force', '--sign', identity, '--timestamp', '--options', 'runtime',
             '--preserve-metadata=identifier,entitlements', '--generate-entitlement-der', app])
    execute(['codesign', '--verify', '--deep', '--strict', app])
    verify_identity(app, team, True, execute)
    # Signing the outer bundle must not remove the nested VM entitlements.
    for path in files:
        if entitlements(path, execute) != original[path]:
            raise ValueError('Outer bundle signing changed nested entitlements.')


def notarize(image, profile, evidence, execute=run):
    return accepted(image, profile, evidence, execute)


def staple_app(app, work, profile, execute=run):
    """Notarize the signed app on its own and staple its ticket to it, before it
    goes into the disk image. The image's ticket covers the app only while the
    image is around: an app dragged to Applications and first opened offline
    has no ticket of its own to show Gatekeeper (found on 1.0.4)."""
    archive = work / 'app-notarization.zip'
    execute(['ditto', '-c', '-k', '--keepParent', app, archive])
    notarize(archive, profile, work / 'app-notarization.json', execute)
    execute(['xcrun', 'stapler', 'staple', app])
    execute(['xcrun', 'stapler', 'validate', app])
    archive.unlink(missing_ok=True)


def manifest_digest(app):
    return hashlib.sha256(json.dumps(_asset_manifest(app), sort_keys=True).encode()).hexdigest()


def publish_directory(source, destination):
    # macOS RENAME_EXCL prevents replacing even an empty directory created by
    # another process between our output check and publication.
    library = ctypes.CDLL(None, use_errno=True)
    rename = library.renamex_np
    rename.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint]
    rename.restype = ctypes.c_int
    if rename(os.fsencode(source), os.fsencode(destination), 4):
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), str(destination))


def unchanged_stage(state, image, stage, candidate):
    if (image.is_symlink() or stage.is_symlink() or candidate.is_symlink()
            or digest(image) != state['image_sha256']
            or manifest_digest(candidate) != state['app_manifest_sha256']):
        raise ValueError('Staged application or submitted installer changed; refusing to resume.')


def resume(work, profile, execute=run):
    if sys.platform != 'darwin':
        raise ValueError('macOS distribution must run on a macOS host.')
    if work.is_symlink() or not work.is_dir():
        raise ValueError('Supply the original release staging directory.')
    work = work.resolve()
    with exclusive(work / 'release.lock'):
        state = json.loads((work / 'release-state.json').read_text())
        image_name = state['image']
        if Path(image_name).name != image_name or not image_name.endswith('.dmg'):
            raise ValueError('Invalid staged installer name.')
        output = Path(state['output'])
        stage = work / 'contents'
        candidate = stage / 'Smol Studio.app'
        image = work / image_name
        if output.exists() or output.is_symlink():
            # Recover a crash after atomic publication but before staging cleanup.
            if output.is_symlink() or not output.is_dir():
                raise ValueError('Release output already exists.')
            published = json.loads((output / 'release.json').read_text())
            artifact = output / image_name
            if (published.get('release_id') != state['release_id'] or artifact.is_symlink()
                    or published.get('sha256') != state.get('artifact_sha256')
                    or digest(artifact) != state.get('artifact_sha256')
                    or (output / (image_name + '.sha256')).read_text() !=
                    state['artifact_sha256'] + '  ' + image_name + '\n'):
                raise ValueError('Release output belongs to different or changed content.')
        else:
            unchanged_stage(state, image, stage, candidate)
            inspect_bundle(candidate)
            verify_identity(image, state['team'], False, execute)
            execute(['codesign', '--verify', '--deep', '--strict', candidate])
            submission = notarize(image, profile, work / 'notarization.json', execute)
            unchanged_stage(state, image, stage, candidate)
            ready = work / 'ready'
            if ready.exists():
                if ready.is_symlink():
                    raise ValueError('Release preparation directory must not be a symlink.')
                remove_stage(ready)
            ready.mkdir()
            artifact = ready / image_name
            # Staple a copy: the submitted artifact and its durable hash stay
            # intact even if stapler is interrupted halfway through writing.
            shutil.copy2(image, artifact)
            if digest(artifact) != state['image_sha256']:
                raise ValueError('Installer changed while preparing its notarization ticket.')
            execute(['xcrun', 'stapler', 'staple', artifact])
            execute(['xcrun', 'stapler', 'validate', artifact])
            execute(['spctl', '--assess', '--type', 'open', '--context', 'context:primary-signature', artifact])
            verify_identity(artifact, state['team'], False, execute)
            verify_image(artifact, candidate, work, execute, assess=True)
            unchanged_stage(state, image, stage, candidate)
            checksum = digest(artifact)
            (ready / (image_name + '.sha256')).write_text(checksum + '  ' + image_name + '\n')
            save(ready / 'release.json', {
                'release_id': state['release_id'], 'version': state['version'],
                'architecture': state['architecture'], 'team': state['team'],
                'certificate': state['certificate'], 'notarization': submission,
                'compatibility': inspect_bundle(candidate),
                'sha256': checksum, 'artifact': image_name,
                'gatekeeper': 'passed', 'ticket': 'stapled', 'input_preserved': True})
            state['artifact_sha256'] = checksum
            save(work / 'release-state.json', state)
            if output.exists() or output.is_symlink():
                raise ValueError('Release output appeared during signing; refusing to replace it.')
            publish_directory(ready, output)
        # Recovery is idempotent after publication. The record survives cleanup.
        if stage.exists():
            if stage.is_symlink():
                raise ValueError('Staging contents must not be a symlink.')
            remove_stage(stage)
        image.unlink(missing_ok=True)
        state['phase'] = 'Published'
        save(work / 'release-state.json', state)
        return output / image_name


# The Finder window a user sees on opening the disk image: a small window with
# the application on the left, Applications on the right, and a background that
# says what to do. Finder reads this from a .DS_Store on the volume that refers
# to the background by the volume's own file records, so it is written afresh
# into each image, not copied from one made earlier.
BACKGROUND = Path(__file__).resolve().parent / 'dmg' / 'background.tiff'
WINDOW = ('.DS_Store', '.background.tiff')


def create_image(stage, image, execute=run):
    try:
        import dmgbuild
    except ImportError as error:
        raise ValueError('Install the disk image tools first: '
                         'pip install -r packaging/requirements-macos.txt') from error
    applications = [entry for entry in stage.iterdir() if entry.suffix == '.app']
    if len(applications) != 1:
        raise ValueError('The disk image holds exactly one application.')
    application = applications[0]
    dmgbuild.build_dmg(str(image), 'Smol Studio', settings={
        'format': 'UDZO',
        'files': [str(application)],
        'symlinks': {'Applications': '/Applications'},
        'background': str(BACKGROUND),
        'window_rect': ((200, 140), (620, 400)),
        'default_view': 'icon-view',
        'show_icon_preview': False,
        'show_status_bar': False,
        'show_tab_view': False,
        'show_toolbar': False,
        'show_pathbar': False,
        'show_sidebar': False,
        'include_icon_view_settings': True,
        'arrange_by': None,
        'icon_size': 112,
        'text_size': 13,
        'label_pos': 'bottom',
        'icon_locations': {application.name: (170, 212), 'Applications': (450, 212)},
    })


def verify_image(image, app, workspace, execute=run, assess=False):
    mount = workspace / 'mounted'
    mount.mkdir(exist_ok=True)
    execute(['hdiutil', 'attach', '-readonly', '-nobrowse', '-mountpoint', mount, image])
    try:
        restored = mount / 'Smol Studio.app'
        if _asset_manifest(restored) != _asset_manifest(app):
            raise ValueError('The disk image changed application contents or permissions.')
        if not (mount / 'Applications').is_symlink() or os.readlink(mount / 'Applications') != '/Applications':
            raise ValueError('The disk image is missing its Applications installation shortcut.')
        if not all((mount / name).is_file() for name in WINDOW):
            raise ValueError('The disk image is missing its installation window layout.')
        execute(['codesign', '--verify', '--deep', '--strict', restored])
        if assess:
            execute(['spctl', '--assess', '--type', 'execute', restored])
    finally:
        execute(['hdiutil', 'detach', mount])


def architecture(app, execute=run):
    arches = set(execute(['lipo', '-archs', app / 'Contents/MacOS/smol-studio']).stdout.decode().split())
    labels = {frozenset({'arm64'}): 'arm64', frozenset({'x86_64'}): 'x86_64',
              frozenset({'arm64', 'x86_64'}): 'universal'}
    if frozenset(arches) not in labels:
        raise ValueError('Unsupported Studio executable architecture.')
    return labels[frozenset(arches)]


def remove_stage(path):
    # This is exclusively our copied, sealed app, never the input application.
    for directory, dirs, files in os.walk(path, followlinks=False):
        for entry in [Path(directory), *(Path(directory) / name for name in dirs + files)]:
            if not entry.is_symlink():
                entry.chmod(stat.S_IMODE(entry.stat().st_mode) | stat.S_IWUSR)
    shutil.rmtree(path)


def release(app, output, identity, team, profile, execute=run):
    if sys.platform != 'darwin':
        raise ValueError('macOS distribution must run on a macOS host.')
    if app.is_symlink() or not app.is_dir() or app.name != 'Smol Studio.app':
        raise ValueError('Supply a prepared Smol Studio.app directory.')
    app = app.resolve()
    if output.exists() or output.is_symlink():
        raise ValueError('The release output must be a new directory.')
    if output.resolve().is_relative_to(app):
        raise ValueError('Release output must be outside the input application.')
    identity_available(identity, team, execute)
    code_files(app)
    execute(['codesign', '--verify', '--deep', '--strict', app])
    info = plistlib.loads((app / 'Contents/Info.plist').read_bytes())
    version = info.get('CFBundleShortVersionString', '')
    if info.get('CFBundleIdentifier') != 'com.smolmachines.studio' or not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', version):
        raise ValueError('Unexpected Studio bundle identifier or version.')
    arch = architecture(app, execute)
    compatibility = inspect_bundle(app)
    output.parent.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix='.studio-distribution-', dir=output.parent))
    # Keep failed staging and notarization evidence; never alter the input app.
    print('Distribution staging: ' + str(work), flush=True)
    source_manifest = _asset_manifest(app)
    stage = work / 'contents'
    stage.mkdir()
    candidate = stage / app.name
    execute(['ditto', app, candidate])
    sign_app(candidate, identity, team, execute)
    staple_app(candidate, work, profile, execute)
    image = work / ('smol-studio-' + version + '-darwin-' + arch + '.dmg')
    create_image(stage, image, execute)
    execute(['codesign', '--force', '--sign', identity, '--timestamp', image])
    verify_identity(image, team, False, execute)
    verify_image(image, candidate, work, execute)
    if _asset_manifest(app) != source_manifest:
        raise ValueError('Input application changed during release preparation.')
    save(work / 'release-state.json', {
        'release_id': uuid.uuid4().hex, 'phase': 'Prepared',
        'version': version, 'architecture': arch, 'team': team, 'certificate': identity,
        'compatibility': compatibility,
        'image': image.name, 'image_sha256': digest(image),
        'app_manifest_sha256': manifest_digest(candidate), 'output': str(output.resolve())})
    return resume(work, profile, execute)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument('--app', type=Path)
    source.add_argument('--resume', type=Path, help='Resume the saved staging directory without another upload')
    parser.add_argument('--output', type=Path)
    parser.add_argument('--identity', help='Developer ID Application certificate SHA-1')
    parser.add_argument('--team', help='Apple Developer team ID')
    parser.add_argument('--keychain-profile', required=True, help='Existing notarytool credential profile')
    args = parser.parse_args()
    if args.resume:
        if any((args.output, args.identity, args.team)):
            parser.error('--resume uses the saved output and signing identity')
        print(resume(args.resume, args.keychain_profile))
    else:
        if not all((args.output, args.identity, args.team)):
            parser.error('--app requires --output, --identity and --team')
        print(release(args.app, args.output, args.identity, args.team, args.keychain_profile))


if __name__ == '__main__':
    main()
