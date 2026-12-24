"""Tests for tools/measure/rr_raw_figures.py on a made-up 4x2 picture."""

import math
import struct
import sys
import unittest
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import rr_raw_figures as rr


def saved(size, kind, texels):
    layout = rr.Saved.LAYOUT[kind]
    head = rr.MAGIC + struct.pack("<4I", *size, kind, 0)
    return rr.Saved(head + b"".join(struct.pack(layout, *t) for t in texels))


def files(records):
    # One value of 256/512 at exponent 2^0: 0.5 in each channel.
    half = 256 | 256 << 9 | 256 << 18 | 15 << 27
    return {
        "rays": saved((2, 1), rr.HALVES, [(0.5, 0.5, 0.5, 0), (1.0, 1.0, 1.0, 0)]),
        "records": saved((2, 1), rr.INTEGERS, [(r, 0) for r in records]),
        # The second block's last pixel reflects for something else only.
        "mask": saved((4, 2), rr.INTEGERS, [(0, 1)] * 7 + [(0, 5)]),
        "clean": saved((4, 2), rr.INTEGERS, [(half, 0)] * 8),
        "normals": saved((4, 2), rr.HALVES, [(0, 0, 1, 0.25)] * 8),
    }


B17 = struct.pack("<2f", 2, 1) + bytes(0x28) + struct.pack("<2f", 4, 2) + bytes(0x340 - 0x38)


class Figures(unittest.TestCase):
    def test_live_blocks_are_compared_block_by_block(self):
        f = rr.figures(files([0, 1 << 24]).get, B17)
        self.assertEqual(f["sizes"], ((2, 1), (4, 2), 2))
        self.assertEqual((f["total"]["live"], f["total"]["pixels"]), (2, 7))
        row = f["roughness"][rr.step(rr.ROUGHNESS, 0.25)]
        self.assertEqual(row.blocks, 2)
        self.assertAlmostEqual(row.clean / 2, 0.5)
        self.assertAlmostEqual(row.ray / 2, 0.75)
        self.assertIn("+50.0%", rr.report(f, (2.0, 0.5)))
        self.assertIn("product 1.000000", rr.report(f, (2.0, 0.5)))

    def test_the_sizes_are_the_pictures_and_b17_must_agree(self):
        # What a build before the fix saved: the title's memory, no sizes.
        rubbish = struct.pack("<2I", 0x1998, 0) + bytes(0x28) + struct.pack("<2I", 26, 0) + bytes(0x340 - 0x38)
        for b17 in (rubbish, b""):
            f = rr.figures(files([0, 1 << 24]).get, b17)
            self.assertEqual(f["sizes"], ((2, 1), (4, 2), 2))
            self.assertEqual(f["total"]["live"], 2)
            self.assertIn("b17.bin is not what the card had", rr.report(f))
        self.assertIn("b17.bin names the same", rr.report(rr.figures(files([0, 0]).get, B17)))
        other = struct.pack("<2f", 3, 2) + bytes(0x28) + struct.pack("<2f", 6, 4) + bytes(0x340 - 0x38)
        with self.assertRaisesRegex(ValueError, "b17.bin names a grid"):
            rr.figures(files([0, 0]).get, other)

    def test_an_odd_picture_has_a_grid_rounded_up(self):
        have = files([0, 0])
        for name in ("mask", "clean", "normals"):
            s = have[name]
            have[name] = saved((3, 1), s.kind, [s.at(x, 0) for x in range(3)])
        f = rr.figures(have.get, struct.pack("<2f", 2, 1) + bytes(0x28) + struct.pack("<2f", 3, 1) + bytes(0x340 - 0x38))
        self.assertEqual(f["sizes"], ((2, 1), (3, 1), 2))
        self.assertEqual((f["total"]["live"], f["total"]["pixels"]), (2, 3))
        have["clean"] = saved((8, 2), rr.INTEGERS, [(0, 0)] * 16)
        with self.assertRaisesRegex(ValueError, "not one or half"):
            rr.figures(have.get, b"")

    def test_without_normals_no_roughness_is_made_up(self):
        have = files([0, 1 << 24])
        del have["normals"]
        said = rr.report(rr.figures(have.get, B17))
        self.assertIn("by roughness: unknown", said)
        self.assertNotIn("roughness 0", said)
        self.assertRegex(said, r"all +2 +0\.5000 +0\.7500 +\+50\.0%")

    def test_blocks_without_a_ray_are_told_apart(self):
        f = rr.figures(files([rr.NO_RAY, rr.CANCELLED]).get, B17)
        self.assertEqual([f["total"][k] for k in ("live", "no ray", "cancelled", "aside")], [0, 1, 1, 0])
        # The second block's fourth pixel is the one that does not reflect.
        f = rr.figures(files([0, 3 << 24]).get, B17)
        self.assertEqual([f["total"][k] for k in ("live", "aside")], [1, 1])
        # Only the first block reflects in every pixel.
        self.assertEqual((f["total"]["whole"], f["total"]["whole live"]), (1, 1))
        self.assertIn("in every pixel: 1 (100.0%) have a live ray", rr.report(f))

    def test_what_the_swap_read_goes_before_the_titles_textures(self):
        have = files([rr.CANCELLED, rr.NO_RAY])
        half, one = 0x3800, 0x3C00
        # The first block's ray is live, for its pixel 2; the second's is dead. Three pixels of the second reflect.
        texels = [(half | half << 16, one | 2 << 16 | 15 << 18 | 1 << 22), (0, 7 << 18)]
        have["used-rays"] = saved((2, 1), rr.INTEGERS, texels)
        quarter = 128 | 128 << 9 | 128 << 18 | 15 << 27
        have["used-clean"] = saved((4, 2), rr.WORDS, [(quarter,)] * 8)
        f = rr.figures(have.get, B17)
        self.assertEqual([f["total"][k] for k in ("reflecting", "live", "no ray", "pixels")], [2, 1, 1, 7])
        self.assertAlmostEqual(f["all"].clean, 0.25)
        self.assertAlmostEqual(f["all"].ray, rr.luma((0.5, 0.5, 1.0)))
        self.assertIn("as the swap read them", rr.report(f))
        self.assertEqual([rr.used(have.get)[0]("mask").at(x, y)[1] for y in range(2) for x in range(4)], [1, 1, 1, 1, 1, 1, 1, 0])
        self.assertEqual(rr.used(have.get)[0]("records").at(0, 0)[0] >> 24 & 3, 2)
        del have["used-clean"]
        self.assertIn("may be the next picture's", rr.report(rr.figures(have.get, B17)))

    def test_a_dimmed_reflection_is_told(self):
        have = files([0, 0])
        # The finished reflection is 0.5; the guide says all of it shows.
        have["specular"] = saved((4, 2), rr.HALVES, [(1, 1, 1, 1)] * 8)
        have["colour"] = saved((4, 2), rr.HALVES, [(0.5, 0.75, 2, 1)] * 4 + [(0.5, 0.125, 2, 1)] * 4)
        f = rr.figures(have.get, B17)
        self.assertEqual(f["kept"], [7, 3, 4 + 3 * 0.25])
        self.assertIn("3 (42.9%); the rays count for 0.679", rr.report(f))
        self.assertEqual(rr.kept_share((0, 1, 1), (0, 1, 1), (1, 1, 1)), 1)
        self.assertEqual(rr.kept_share((0, 1, 1), (1, 1, 1), (1, 1, 1)), 0)

    def test_a_missing_or_torn_file_is_said(self):
        have = files([0, 0])
        del have["clean"]
        with self.assertRaisesRegex(ValueError, "clean"):
            rr.figures(have.get, B17)
        with self.assertRaisesRegex(ValueError, "bytes"):
            rr.Saved(rr.MAGIC + struct.pack("<4I", 2, 2, 0, 0) + bytes(8))
        with self.assertRaises(ValueError):
            rr.Saved(b"something else")

    def test_the_picture_is_written_as_a_png(self):
        picture = saved((2, 1), rr.HALVES, [(0, 1, math.inf, 1), (1, 1, 1, 1)])
        data = rr.png(picture, (2, 1))
        at = data.index(b"IDAT")
        length = struct.unpack(">I", data[at - 4:at])[0]
        rows = zlib.decompress(data[at + 4:at + 4 + length])
        grey = int(0.5 ** (1 / 2.2) * 255 + 0.5)
        self.assertEqual(list(rows), [0, 0, grey, 0, grey, grey, grey])


if __name__ == "__main__":
    unittest.main()
