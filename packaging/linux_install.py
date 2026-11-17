"""Describe every packaged Linux asset for the native per-user installer."""
import hashlib
import json
import os
from pathlib import Path
import stat

MANIFEST = 'install-manifest.json'


def write_manifest(root: Path):
    entries = {}
    for directory, folders, files in os.walk(root, followlinks=False):
        for name in folders + files:
            path = Path(directory) / name
            relative = path.relative_to(root).as_posix()
            if relative == MANIFEST:
                continue
            metadata = path.lstat()
            mode = stat.S_IMODE(metadata.st_mode)
            if stat.S_ISLNK(metadata.st_mode):
                entries[relative] = {'kind': 'link', 'target': os.readlink(path)}
            elif stat.S_ISDIR(metadata.st_mode):
                entries[relative] = {'kind': 'directory', 'mode': mode}
            elif stat.S_ISREG(metadata.st_mode):
                with path.open('rb') as source:
                    digest = hashlib.file_digest(source, 'sha256').hexdigest()
                entries[relative] = {'kind': 'file', 'mode': mode, 'sha256': digest}
            else:
                raise ValueError(f'Unsupported installation asset: {relative}')
    (root / MANIFEST).write_text(json.dumps({'version': 1, 'entries': entries}, sort_keys=True, indent=2) + '\n')
