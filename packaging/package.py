#!/usr/bin/env python3
"""Build Studio with checksum-verified Smol CLI and Docker engine distributions."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile
from runtime_bundle import validate_gpu_assets, archive_guest_rootfs, pair_cli_engine, select_guest_archive, seal_runtime, share_runtime_assets, validate_disk_templates, validate_matching_runtimes, validate_studio_capabilities, extract_runtime_tar, verify_macos_archive
from docker_tools import bundle as bundle_docker_tools, target, verify_machine
from container_engine_image import bundle_engine_image, bundles_engine_image
from linux_install import write_manifest
from macos_compatibility import inspect_bundle
from runtime_firmware import validate_firmware
from app_helper import bundle_helper
from release_macos import create_image, verify_image

app = Path(__file__).resolve().parent.parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--cli-archive', type=Path, required=True)
parser.add_argument('--cli-checksums', type=Path, required=True)
parser.add_argument('--runtime-archive', type=Path, required=True)
parser.add_argument('--checksums', type=Path, required=True)
parser.add_argument('--output', type=Path, default=app / 'dist')
parser.add_argument('--tool-cache', type=Path, default=app / 'target' / 'docker-tools-cache')
args = parser.parse_args()
def verified_archive(path, checksums):
    path = path.resolve()
    expected = next((line.split()[0] for line in checksums.read_text().splitlines()
                     if len(line.split()) == 2 and line.split()[1].lstrip('*').removeprefix('./') == path.name), None)
    with path.open('rb') as source:
        digest = hashlib.file_digest(source, 'sha256').hexdigest()
    if expected is None or digest != expected:
        raise SystemExit(f'Archive checksum is missing or does not match: {path.name}')
    return path, digest

archive, actual = verified_archive(args.runtime_archive, args.checksums)
cli_archive, cli_digest = verified_archive(args.cli_archive, args.cli_checksums)
version = tomllib.loads((app / 'Cargo.toml').read_text())['package']['version']
system, arch = target()
if system not in ('linux', 'darwin', 'windows'):
    raise SystemExit('Supported desktop platforms are macOS, Linux and Windows.')
for distribution in (archive, cli_archive):
    if f'-{system}-{arch}.' not in distribution.name:
        raise SystemExit('Both archives must match this build host and architecture.')
if (not archive.name.startswith('smolvm-') or not cli_archive.name.startswith('smol-') or
        archive.name.removeprefix('smolvm-') != cli_archive.name.removeprefix('smol-')):
    raise SystemExit('Smol CLI and engine archives must have matching versions and formats.')
# Cargo reports the actual artifact, including CARGO_TARGET_DIR / configured targets.
built = subprocess.run(['cargo', 'build', '--release', '--locked', '--message-format=json',
                        '--manifest-path', str(app / 'Cargo.toml')],
                       check=True, stdout=subprocess.PIPE, text=True)
artifacts = [json.loads(line) for line in built.stdout.splitlines()]
executables = [Path(item['executable']) for item in artifacts
               if item.get('reason') == 'compiler-artifact'
               and item.get('target', {}).get('name') == 'smol-studio'
               and item.get('executable')]
if len(executables) != 1:
    raise SystemExit('Cargo must report exactly one Studio executable.')
verify_machine(executables[0], system, arch)
args.output.mkdir(parents=True, exist_ok=True)
name = f'smol-studio-{version}-{system}-{arch}'
def write_checksum(artifact):
    with artifact.open('rb') as source:
        digest = hashlib.file_digest(source, 'sha256').hexdigest()
    artifact.with_suffix(artifact.suffix + '.sha256').write_text(f'{digest}  {artifact.name}\n')
    print(artifact)


with tempfile.TemporaryDirectory() as temporary:
    temporary = Path(temporary)
    def extract_distribution(source, name, executable):
        extracted = temporary / name
        extracted.mkdir()
        if source.suffix == '.zip':
            with zipfile.ZipFile(source) as distribution:
                for item in distribution.infolist():
                    if not (extracted / item.filename).resolve().is_relative_to(extracted):
                        raise SystemExit('Unsafe path in distribution archive.')
                distribution.extractall(extracted)
        else:
            extract_runtime_tar(source, extracted)
        candidates = [path for path in extracted.rglob(executable) if path.is_file()]
        if len(candidates) != 1:
            raise SystemExit(f'Archive must contain exactly one {executable} launcher.')
        return candidates[0].parent

    suffix = '.exe' if system == 'windows' else ''
    cli = extract_distribution(cli_archive, 'cli', 'smol' + suffix)
    engine = extract_distribution(archive, 'engine', 'smolvm' + suffix)
    validate_disk_templates(cli)
    validate_disk_templates(engine)
    validate_matching_runtimes(cli, engine)
    if system == 'darwin':
        validate_firmware(cli, arch)
    root = temporary / name; root.mkdir()
    if system == 'darwin':
        bundle = root / 'Smol Studio.app'
        contents = bundle / 'Contents'; binaries = contents / 'MacOS'; binaries.mkdir(parents=True)
        bundle_helper(artifacts, contents)
        with (contents / 'Info.plist').open('wb') as file:
            plistlib.dump({'CFBundleName': 'Smol Studio', 'CFBundleDisplayName': 'Smol Studio',
                          'CFBundleIdentifier': 'com.smolmachines.studio', 'CFBundleExecutable': 'smol-studio',
                          'CFBundlePackageType': 'APPL', 'CFBundleShortVersionString': version,
                          'CFBundleVersion': version, 'NSHighResolutionCapable': True, 'CFBundleIconFile': 'SmolStudio.icns'}, file)
    else:
        binaries = root
    studio = 'smol-studio.exe' if system == 'windows' else 'smol-studio'
    shutil.copy2(executables[0], binaries / studio)
    resources = contents / 'Resources' if system == 'darwin' else binaries
    (resources / 'licenses').mkdir(parents=True, exist_ok=True)
    shutil.copy2(app / 'assets/Inter-LICENSE.txt', resources / 'licenses/Inter.txt')
    shutil.copy2(app / 'assets/Lucide-LICENSE.txt', resources / 'licenses/Lucide.txt')
    shutil.copytree(cli, resources / 'runtime', symlinks=True)
    shutil.copytree(engine, resources / 'engine', symlinks=True)
    docker_tools = bundle_docker_tools(resources / 'docker', args.tool_cache, system, arch)
    if bundles_engine_image(system, arch):
        bundle_engine_image(resources / 'docker' / 'engine-image.tar', args.tool_cache, system, arch)
    if system in ('darwin', 'linux'):
        pair_cli_engine(resources / 'runtime', resources / 'engine')
        # Guest-only symlinks are invalid host links under strict macOS signing.
        # Keep guest links and modes out of Linux host installation trees too.
        # The engine discovers these archives and extracts them into its cache.
        archive_guest_rootfs(resources / 'runtime')
        archive_guest_rootfs(resources / 'engine')
        select_guest_archive(resources / 'runtime', 'smol', 'exec "$SMOL_BIN" "$@"')
        select_guest_archive(resources / 'engine', 'smolvm', 'exec "$SMOLVM_BIN" "$@"')
        validate_gpu_assets(resources / 'engine', system)
        if system == 'darwin':
            share_runtime_assets(resources / 'runtime', resources / 'engine')
        # Runtime templates expand into the user cache instead of adding files
        # inside the installed application on its first machine/container launch.
        seal_runtime(resources / 'runtime')
        seal_runtime(resources / 'engine')
    validate_studio_capabilities(resources / 'runtime', resources / 'engine')
    (root / 'build.json').write_text(json.dumps({
        'studioVersion': version, 'cliArchive': cli_archive.name, 'cliSha256': cli_digest,
        'runtimeArchive': archive.name, 'runtimeSha256': actual,
        'platform': system, 'architecture': arch,
        'dockerTools': {item['name']: item['version'] for item in docker_tools['artifacts']}}, indent=2))
    if system == 'linux':
        shutil.copy2(app / 'packaging' / 'smol-studio.svg', root)
    if system == 'darwin':
        iconset = temporary / 'SmolStudio.iconset'
        iconset.mkdir()
        # macOS 26 draws a greyscale icon on a grey plate, so every size is written in sRGB.
        srgb = '/System/Library/ColorSync/Profiles/sRGB Profile.icc'
        for size in (16, 32, 128, 256, 512):
            for scale in (1, 2):
                label = f'icon_{size}x{size}' + ('@2x' if scale == 2 else '') + '.png'
                subprocess.run(['sips', '-z', str(size * scale), str(size * scale), '-m', srgb,
                                str(app / 'packaging/smol-studio.png'), '--out', str(iconset / label)],
                               check=True, stdout=subprocess.DEVNULL)
        subprocess.run(['iconutil', '-c', 'icns', str(iconset), '-o', str(resources / 'SmolStudio.icns')], check=True)
        compatibility = inspect_bundle(bundle, require_declaration=False)
        info_path = contents / 'Info.plist'
        info = plistlib.loads(info_path.read_bytes())
        info['LSMinimumSystemVersion'] = compatibility['minimum_macos']
        info_path.write_bytes(plistlib.dumps(info))
        (root / 'macos-compatibility.json').write_text(json.dumps(compatibility, indent=2) + '\n')
        # Distribution signing/notarization is a release step; this enables local testing.
        subprocess.run(['codesign', '--force', '--sign', '-', str(bundle)], check=True)
        subprocess.run(['codesign', '--verify', '--deep', '--strict', str(bundle)], check=True)
    if system == 'linux':
        write_manifest(root)
        destination = args.output / f'{name}.tar.gz'
        with tarfile.open(destination, 'w:gz') as bundle:
            bundle.add(root, arcname=name)
    elif system == 'darwin':
        destination = args.output / f'{name}.zip'
        subprocess.run(['ditto', '-c', '-k', '--sequesterRsrc', '--keepParent', str(root), str(destination)], check=True)
        verify_macos_archive(destination, bundle, temporary / 'archive-check')
        stage = temporary / 'image-contents'
        stage.mkdir()
        (temporary / 'archive-check' / name / bundle.name).rename(stage / bundle.name)
        image = destination.with_suffix('.dmg')
        with tempfile.TemporaryDirectory(dir=args.output) as staging:
            candidate = Path(staging) / image.name
            create_image(stage, candidate)
            verify_image(candidate, bundle, temporary)
            candidate.replace(image)
        write_checksum(image)
    else:
        destination = Path(shutil.make_archive(str(args.output / name), 'zip', root_dir=temporary, base_dir=name))
    write_checksum(destination)
