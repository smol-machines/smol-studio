"""Build the pinned Docker client tool bundle without shipping a Docker daemon."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import stat
import struct
import tarfile
import tempfile
import urllib.parse
import urllib.request
import zipfile

LOCK = Path(__file__).with_name('docker_tools.lock.json')
MAX_BYTES = 256 * 1024 * 1024


def sha256(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def target(system=None, architecture=None):
    system = (system or platform.system()).lower()
    architecture = (architecture or platform.machine()).lower()
    architecture = {'amd64': 'x86_64', 'aarch64': 'arm64'}.get(architecture, architecture)
    return system, architecture


def relative_path(value):
    path = PurePosixPath(value)
    if (not value or path.is_absolute() or '..' in path.parts or '\\' in value
            or ':' in value or path.as_posix() != value):
        raise ValueError(f'Invalid tool bundle path: {value!r}')
    return path


def cached(item, cache, opener=urllib.request.urlopen):
    expected = item['sha256']
    if not re.fullmatch('[a-f0-9]{64}', expected):
        raise ValueError('Tool checksum must be a pinned SHA-256 digest.')
    source = urllib.parse.urlsplit(item['url'])
    if source.scheme != 'https' or source.hostname not in {
        'download.docker.com', 'github.com', 'raw.githubusercontent.com',
    }:
        raise ValueError('Tool downloads must use an official HTTPS source.')
    cache.mkdir(parents=True, exist_ok=True)
    destination = cache / expected
    if destination.is_symlink():
        raise ValueError('Tool cache entry must not be a symlink.')
    if destination.exists():
        if not destination.is_file() or sha256(destination) != expected:
            raise ValueError('Cached tool checksum does not match; no bundle was published.')
        return destination
    with tempfile.NamedTemporaryFile(dir=cache, prefix='.download-', delete=False) as file:
        temporary = Path(file.name)
        try:
            request = urllib.request.Request(item['url'], headers={'User-Agent': 'smol-studio-packager'})
            with opener(request, timeout=60) as response:
                if urllib.parse.urlsplit(response.geturl()).scheme != 'https':
                    raise ValueError('Tool download redirected away from HTTPS.')
                total = 0
                for chunk in iter(lambda: response.read(1024 * 1024), b''):
                    total += len(chunk)
                    if total > MAX_BYTES:
                        raise ValueError('Tool download exceeded its size limit.')
                    file.write(chunk)
            file.flush()
            if sha256(temporary) != expected:
                raise ValueError('Downloaded tool checksum does not match the lock file.')
        except BaseException:
            file.close()
            temporary.unlink(missing_ok=True)
            raise
    temporary.replace(destination)
    return destination


def copy_bounded(source, destination, size):
    if not 0 < size <= MAX_BYTES:
        raise ValueError('Invalid tool member size.')
    with destination.open('xb') as output:
        remaining = size
        while remaining:
            chunk = source.read(min(1024 * 1024, remaining))
            if not chunk:
                raise ValueError('Tool archive member is truncated.')
            output.write(chunk)
            remaining -= len(chunk)
        if source.read(1):
            raise ValueError('Tool archive member exceeds its declared size.')


def copy_member(archive, kind, member, destination):
    relative_path(member)
    if kind == 'tgz':
        with tarfile.open(archive, 'r:gz') as source:
            matches = [entry for entry in source.getmembers() if entry.name == member]
            if len(matches) != 1 or not matches[0].isreg():
                raise ValueError('Tool archive must contain one regular file at the pinned path.')
            with source.extractfile(matches[0]) as stream:
                copy_bounded(stream, destination, matches[0].size)
    elif kind == 'zip':
        with zipfile.ZipFile(archive) as source:
            matches = [entry for entry in source.infolist() if entry.filename == member]
            if (len(matches) != 1 or matches[0].is_dir()
                    or stat.S_ISLNK(matches[0].external_attr >> 16)):
                raise ValueError('Tool archive must contain one regular file at the pinned path.')
            with source.open(matches[0]) as stream:
                copy_bounded(stream, destination, matches[0].file_size)
    else:
        raise ValueError('Unsupported Docker client archive format.')


def verify_machine(path, system, architecture):
    """Reject a mislabeled executable before publishing it in an app bundle."""
    with path.open('rb') as source:
        header = source.read(64)
        valid = False
        if system == 'linux' and header[:6] == b'\x7fELF\x02\x01' and len(header) >= 20:
            valid = struct.unpack_from('<H', header, 18)[0] == {'x86_64': 62, 'arm64': 183}.get(architecture)
        elif system == 'darwin' and header[:4] == b'\xcf\xfa\xed\xfe' and len(header) >= 8:
            valid = struct.unpack_from('<I', header, 4)[0] == {'x86_64': 0x1000007, 'arm64': 0x100000c}.get(architecture)
        elif system == 'windows' and header[:2] == b'MZ' and len(header) == 64:
            offset = struct.unpack_from('<I', header, 60)[0]
            if 64 <= offset <= path.stat().st_size - 6:
                source.seek(offset)
                pe = source.read(6)
                valid = pe[:4] == b'PE\0\0' and struct.unpack_from('<H', pe, 4)[0] == {'x86_64': 0x8664, 'arm64': 0xaa64}.get(architecture)
        if not valid:
            raise ValueError(f'Executable is not a supported {system}-{architecture} binary: {path.name}')


def bundle(output, cache, system=None, architecture=None, *, lock_path=LOCK, opener=urllib.request.urlopen):
    system, architecture = target(system, architecture)
    lock = json.loads(lock_path.read_text())
    if lock.get('schema') != 1:
        raise ValueError('Unsupported Docker tools lock schema.')
    artifacts = lock['targets'].get(f'{system}-{architecture}')
    if not artifacts:
        raise ValueError(f'No pinned Docker client tools for {system}-{architecture}.')
    if len(artifacts) != 4 or {item['name'] for item in artifacts} != {'docker', 'compose', 'buildx', 'credentials'}:
        raise ValueError('The bundle requires Docker CLI, Compose, Buildx and a native credential helper.')
    entries = artifacts + lock['licenses']
    destinations = [relative_path(item['destination']).as_posix() for item in entries]
    if (len(destinations) != len(set(destinations))
            or {'manifest.json', 'licenses/docker-LICENSE.txt'}.intersection(destinations)):
        raise ValueError('Tool destinations must be unique.')
    if output.exists() or output.is_symlink():
        raise ValueError('Refusing to replace an existing tool bundle.')
    output.parent.mkdir(parents=True, exist_ok=True)
    manifest = {'schema': 1, 'platform': system, 'architecture': architecture, 'artifacts': [], 'licenses': []}
    with tempfile.TemporaryDirectory(dir=output.parent, prefix='.docker-tools-') as temporary:
        stage = Path(temporary) / 'tools'
        stage.mkdir()
        for item in entries:
            downloaded = cached(item, cache, opener)
            destination = stage.joinpath(*relative_path(item['destination']).parts)
            destination.parent.mkdir(parents=True, exist_ok=True)
            executable = item in artifacts
            if executable and item['format'] != 'file':
                copy_member(downloaded, item['format'], item['member'], destination)
                license_path = stage / 'licenses/docker-LICENSE.txt'
                license_path.parent.mkdir(exist_ok=True)
                copy_member(downloaded, item['format'], item['license_member'], license_path)
                manifest['licenses'].append({'name': 'docker-LICENSE', 'destination': 'licenses/docker-LICENSE.txt', 'sha256': sha256(license_path), 'archive_sha256': item['sha256']})
            else:
                with downloaded.open('rb') as stream:
                    copy_bounded(stream, destination, downloaded.stat().st_size)
            if executable:
                verify_machine(destination, system, architecture)
            destination.chmod(0o755 if executable else 0o644)
            record = dict(item, installed_sha256=sha256(destination))
            manifest['artifacts' if executable else 'licenses'].append(record)
        (stage / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
        if output.exists() or output.is_symlink():
            raise ValueError('Tool bundle destination appeared during preparation.')
        stage.rename(output)
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--cache', type=Path, required=True)
    args = parser.parse_args()
    result = bundle(args.output, args.cache)
    print(json.dumps({'platform': result['platform'], 'architecture': result['architecture'],
                      'tools': {item['name']: item['version'] for item in result['artifacts']}}))


if __name__ == '__main__':
    main()
