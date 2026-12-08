"""Stage the Docker daemon image so a new container workspace starts without a download."""
import hashlib
from pathlib import Path
import subprocess
import tempfile

from docker_tools import cached, copy_member

RELEASE = 'https://github.com/google/go-containerregistry/releases/download/v0.21.9/'
# The tool runs on the packaging host, which is also the platform being packaged.
TOOLS = {
    ('darwin', 'arm64'): ('go-containerregistry_Darwin_arm64.tar.gz',
                          '11cc3640e53473eb0d8c501068573e52a259f4d82177e6dd11b7bacb8955459e'),
    ('linux', 'arm64'): ('go-containerregistry_Linux_arm64.tar.gz',
                         '1f4c647b7bb260ab5435661df5b526cf59950ebf95201790db7183ac189cbcbd'),
    ('linux', 'x86_64'): ('go-containerregistry_Linux_x86_64.tar.gz',
                          '5c16d8ddb971cb1d5e6ed8b1e743da8224414eeba2c2762d8f1a61b2f095699e'),
}
# The guest is Linux on the host's architecture: (image platform, archive checksum).
IMAGES = {
    'arm64': ('linux/arm64', '4d9250893000f9920b2c282644aab0d3974e292f91d98243ea861f7e08a58f6b'),
    'x86_64': ('linux/amd64', 'c071c37398d5b30c1e107a45503b335f3cbc7c6bf40626d0d7d615e273fd6158'),
}


def bundles_engine_image(system, arch):
    return (system, arch) in TOOLS


def bundle_engine_image(destination, cache, system, arch):
    image = Path(__file__).with_name('container-engine-image.txt').read_text().strip()
    name, checksum = TOOLS[(system, arch)]
    platform, expected = IMAGES[arch]
    tool = cached({'url': RELEASE + name, 'sha256': checksum}, cache)
    with tempfile.TemporaryDirectory() as work:
        crane = Path(work) / 'crane'
        copy_member(tool, 'tgz', 'crane', crane)
        crane.chmod(0o755)
        subprocess.run([crane, 'pull', '--platform=' + platform, 'docker.io/library/' + image,
                        destination], check=True)
    with destination.open('rb') as archive:
        digest = hashlib.file_digest(archive, 'sha256').hexdigest()
    if digest != expected:
        raise ValueError('Bundled Docker engine archive did not match its pinned checksum.')
