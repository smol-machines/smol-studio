"""Stage the Linux/arm64 Docker daemon image for offline Apple Silicon setup."""
import hashlib
from pathlib import Path
import subprocess
import tempfile

from docker_tools import cached, copy_member


def bundle_engine_image(destination, cache):
    image = Path(__file__).with_name('container-engine-image.txt').read_text().strip()
    tool = cached({
        'url': 'https://github.com/google/go-containerregistry/releases/download/'
               'v0.21.9/go-containerregistry_Darwin_arm64.tar.gz',
        'sha256': '11cc3640e53473eb0d8c501068573e52a259f4d82177e6dd11b7bacb8955459e',
    }, cache)
    with tempfile.TemporaryDirectory() as work:
        crane = Path(work) / 'crane'
        copy_member(tool, 'tgz', 'crane', crane)
        crane.chmod(0o755)
        subprocess.run([crane, 'pull', '--platform=linux/arm64', 'docker.io/library/' + image,
                        destination], check=True)
    with destination.open('rb') as archive:
        digest = hashlib.file_digest(archive, 'sha256').hexdigest()
    if digest != '4d9250893000f9920b2c282644aab0d3974e292f91d98243ea861f7e08a58f6b':
        raise ValueError('Bundled ARM64 Docker engine archive did not match its pinned checksum.')
