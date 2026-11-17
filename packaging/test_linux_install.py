import json
from pathlib import Path
import sys
import tempfile
import unittest

from linux_install import MANIFEST, write_manifest


class LinuxManifest(unittest.TestCase):
    @unittest.skipIf(sys.platform == 'win32', 'Unix symlink permissions')
    def test_records_links_without_following_guest_paths_and_detects_content_changes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'engine').mkdir()
            (root / 'engine/tool').write_bytes(b'first')
            (root / 'engine/tool').chmod(0o755)
            (root / 'engine/link').symlink_to('tool')
            write_manifest(root)
            first = json.loads((root / MANIFEST).read_text())
            self.assertEqual(first['entries']['engine/link'], {'kind': 'link', 'target': 'tool'})
            self.assertEqual(first['entries']['engine/tool']['mode'], 0o755)
            self.assertNotIn(MANIFEST, first['entries'])
            write_manifest(root)
            self.assertEqual(first, json.loads((root / MANIFEST).read_text()))
            (root / 'engine/tool').write_bytes(b'second')
            write_manifest(root)
            self.assertNotEqual(first['entries']['engine/tool']['sha256'], json.loads((root / MANIFEST).read_text())['entries']['engine/tool']['sha256'])


if __name__ == '__main__':
    unittest.main()
