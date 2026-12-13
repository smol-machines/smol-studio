from pathlib import Path
import struct
import unittest

ICON = Path(__file__).parent / 'smol-studio.png'
GREY, RGB = 0, 2


class MacIconArt(unittest.TestCase):
    def test_is_full_bleed_and_opaque(self):
        # macOS 26 sets art with any transparent pixel on a grey tile of its
        # own, so the source the icns is built from carries no alpha channel.
        data = ICON.read_bytes()
        self.assertEqual(data[:8], b'\x89PNG\r\n\x1a\n')
        self.assertEqual(data[12:16], b'IHDR')
        width, height, _depth, color = struct.unpack('>IIBB', data[16:26])
        self.assertEqual((width, height), (1024, 1024))
        self.assertIn(color, (GREY, RGB))


if __name__ == '__main__':
    unittest.main()
