import hashlib
import io
import json
from pathlib import Path
import stat
import struct
import tarfile
import tempfile
import unittest
import zipfile

from docker_tools import bundle, cached, target, verify_machine


def executable(system, architecture):
    data = bytearray(128)
    if system == 'linux':
        data[:6] = b'\x7fELF\x02\x01'
        struct.pack_into('<H', data, 18, {'x86_64': 62, 'arm64': 183}[architecture])
    elif system == 'darwin':
        data[:4] = b'\xcf\xfa\xed\xfe'
        struct.pack_into('<I', data, 4, {'x86_64': 0x1000007, 'arm64': 0x100000c}[architecture])
    else:
        data[:2] = b'MZ'
        struct.pack_into('<I', data, 60, 64)
        data[64:68] = b'PE\0\0'
        struct.pack_into('<H', data, 68, {'x86_64': 0x8664, 'arm64': 0xaa64}[architecture])
    return bytes(data)


class Response(io.BytesIO):
    def __init__(self, data, url):
        super().__init__(data)
        self.url = url

    def geturl(self):
        return self.url


class ToolsTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.output = self.root / 'tools'
        self.cache = self.root / 'cache'
        self.lock = self.root / 'lock.json'
        self.payloads = {}
        self.fetches = []

    def open(self, request, timeout):
        self.fetches.append(request.full_url)
        return Response(self.payloads[request.full_url], request.full_url)

    def fixture(self, system='linux', architecture='x86_64', *, link=False, duplicate=False):
        suffix = '.exe' if system == 'windows' else ''
        binary = executable(system, architecture)
        archive = io.BytesIO()
        member = 'bin/docker' + suffix
        if system == 'windows':
            with zipfile.ZipFile(archive, 'w') as output:
                info = zipfile.ZipInfo(member)
                info.external_attr = ((stat.S_IFLNK if link else stat.S_IFREG) | 0o755) << 16
                output.writestr(info, binary)
                output.writestr('doc/LICENSE', b'upstream license')
                output.writestr('bin/dockerd.exe', b'do not ship a daemon')
        else:
            with tarfile.open(fileobj=archive, mode='w:gz') as output:
                for _ in range(2 if duplicate else 1):
                    info = tarfile.TarInfo(member)
                    info.size = len(binary)
                    if link:
                        info.type = tarfile.SYMTYPE
                        info.linkname = '/outside'
                        info.size = 0
                    output.addfile(info, None if link else io.BytesIO(binary))
                for name, data in [('doc/LICENSE', b'upstream license'), ('bin/dockerd', b'do not ship a daemon'), ('../../escape', b'do not extract')]:
                    info = tarfile.TarInfo(name)
                    info.size = len(data)
                    output.addfile(info, io.BytesIO(data))
        artifacts = []
        for name, destination, payload in [
            ('docker', 'bin/docker' + suffix, archive.getvalue()),
            ('compose', 'cli-plugins/docker-compose' + suffix, binary),
            ('buildx', 'cli-plugins/docker-buildx' + suffix, binary),
            ('credentials', 'bin/docker-credential-native' + suffix, binary),
        ]:
            url = 'https://github.com/docker/fixture/releases/download/v1/' + name
            self.payloads[url] = payload
            row = {'name': name, 'version': '1', 'url': url, 'sha256': hashlib.sha256(payload).hexdigest(), 'destination': destination, 'format': 'file'}
            if name == 'docker':
                row.update(format='zip' if system == 'windows' else 'tgz', member=member, license_member='doc/LICENSE')
            artifacts.append(row)
        self.data = {'schema': 1, 'targets': {system + '-' + architecture: artifacts}, 'licenses': []}
        self.save()
        return artifacts

    def save(self):
        self.lock.write_text(json.dumps(self.data))

    def build(self, system='linux', architecture='x86_64'):
        return bundle(self.output, self.cache, system, architecture, lock_path=self.lock, opener=self.open)

    def test_only_client_tools_and_license_are_published_and_cache_is_reused(self):
        self.fixture()
        manifest = self.build()
        self.assertEqual({p.relative_to(self.output).as_posix() for p in self.output.rglob('*') if p.is_file()}, {
            'bin/docker', 'bin/docker-credential-native', 'cli-plugins/docker-compose',
            'cli-plugins/docker-buildx', 'licenses/docker-LICENSE.txt', 'manifest.json',
        })
        self.assertEqual(len(manifest['artifacts']), 4)
        first_fetches = list(self.fetches)
        self.output = self.root / 'second'
        self.build()
        self.assertEqual(self.fetches, first_fetches)
        self.assertEqual((self.output / 'licenses/docker-LICENSE.txt').read_bytes(), b'upstream license')
        self.assertFalse((self.root.parent / 'escape').exists())

    def test_each_platform_and_architecture_uses_its_own_binary_format(self):
        for system, architecture in [('darwin', 'arm64'), ('darwin', 'x86_64'), ('linux', 'arm64'), ('windows', 'x86_64')]:
            with self.subTest(system=system, architecture=architecture):
                self.fixture(system, architecture)
                self.output = self.root / (system + architecture)
                self.assertEqual(self.build(system, architecture)['architecture'], architecture)

    def test_bad_download_is_not_cached_or_published(self):
        rows = self.fixture()
        self.payloads[rows[0]['url']] = b'changed download'
        with self.assertRaisesRegex(ValueError, 'checksum'):
            self.build()
        self.assertFalse(self.output.exists())
        self.assertEqual(list(self.cache.iterdir()), [])

    def test_corrupt_cache_is_rejected_without_network_or_publication(self):
        rows = self.fixture()
        self.cache.mkdir()
        (self.cache / rows[0]['sha256']).write_bytes(b'corrupt')
        with self.assertRaisesRegex(ValueError, 'Cached tool checksum'):
            self.build()
        self.assertFalse(self.output.exists())
        self.assertEqual(self.fetches, [])

    def test_link_and_duplicate_client_archive_members_are_rejected(self):
        for system, kwargs in [('linux', {'link': True}), ('windows', {'link': True}), ('linux', {'duplicate': True})]:
            with self.subTest(system=system, kwargs=kwargs):
                self.fixture(system, **kwargs)
                with self.assertRaisesRegex(ValueError, 'one regular file'):
                    self.build(system)
                self.assertFalse(self.output.exists())

    def test_wrong_architecture_cannot_publish_a_partial_bundle(self):
        rows = self.fixture()
        row = rows[1]
        changed = executable('linux', 'arm64')
        self.payloads[row['url']] = changed
        row['sha256'] = hashlib.sha256(changed).hexdigest()
        self.save()
        with self.assertRaisesRegex(ValueError, 'linux-x86_64 binary'):
            self.build()
        self.assertFalse(self.output.exists())

    def test_unsafe_and_duplicate_destinations_are_rejected_before_download(self):
        for destination in ['../outside', '/absolute', 'bin\\escape', 'C:/escape', 'bin/docker']:
            with self.subTest(destination=destination):
                rows = self.fixture()
                rows[1]['destination'] = destination
                self.save()
                with self.assertRaises(ValueError):
                    self.build()
                self.assertEqual(self.fetches, [])

    def test_existing_bundle_is_never_replaced(self):
        self.fixture()
        self.output.mkdir()
        (self.output / 'keep').write_text('existing')
        with self.assertRaisesRegex(ValueError, 'existing tool bundle'):
            self.build()
        self.assertEqual((self.output / 'keep').read_text(), 'existing')
        self.assertEqual(self.fetches, [])

    def test_incomplete_tool_set_cannot_be_published(self):
        rows = self.fixture()
        rows.pop()
        self.save()
        with self.assertRaisesRegex(ValueError, 'requires Docker CLI'):
            self.build()
        self.assertFalse(self.output.exists())

    def test_http_redirect_is_rejected(self):
        row = self.fixture()[0]
        with self.assertRaisesRegex(ValueError, 'away from HTTPS'):
            cached(row, self.cache, lambda request, timeout: Response(self.payloads[row['url']], 'http://github.com/fixture'))
        self.assertEqual(list(self.cache.iterdir()), [])

    def test_windows_arm64_is_normalized_and_has_no_silent_x64_fallback(self):
        self.assertEqual(target('Windows', 'ARM64'), ('windows', 'arm64'))
        self.fixture('windows', 'x86_64')
        with self.assertRaisesRegex(ValueError, 'No pinned Docker client tools for windows-arm64'):
            self.build('Windows', 'ARM64')
        self.assertEqual(self.fetches, [])


if __name__ == '__main__':
    unittest.main()
