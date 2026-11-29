import gzip
import hashlib
import importlib.util
import io
import sys
import unittest
from pathlib import Path


SOURCE = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location("daia_oci_layer_writer", SOURCE)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class OCIStreamingLayerTests(unittest.TestCase):
    def fixture(self):
        raw = b"DAIA synthetic layer\\n" * 1000
        compressed = gzip.compress(raw, mtime=0)
        blob_digest = "sha256:" + hashlib.sha256(compressed).hexdigest()
        diff_id = "sha256:" + hashlib.sha256(raw).hexdigest()
        return raw, compressed, blob_digest, diff_id

    def stream(self, compressed, blob_digest, blob_size,
               diff_id, limit, chunk_size=31):
        writer = io.BytesIO()
        result = MODULE.stream_verified_oci_layer_to_tar(
            io.BytesIO(compressed),
            writer,
            blob_digest,
            blob_size,
            diff_id,
            limit,
            chunk_size,
        )
        return result, writer.getvalue()

    def test_valid_stream_preserves_uncompressed_bytes(self):
        raw, compressed, digest, diff_id = self.fixture()
        count, output = self.stream(
            compressed, digest, len(compressed), diff_id, len(raw)
        )
        self.assertEqual(count, len(raw))
        self.assertEqual(output, raw)

    def test_rejects_compressed_digest_mismatch(self):
        raw, compressed, digest, diff_id = self.fixture()
        with self.assertRaises(ValueError):
            self.stream(
                compressed, "sha256:" + "0" * 64,
                len(compressed), diff_id, len(raw)
            )

    def test_rejects_uncompressed_diff_id_mismatch(self):
        raw, compressed, digest, diff_id = self.fixture()
        with self.assertRaises(ValueError):
            self.stream(
                compressed, digest, len(compressed),
                "sha256:" + "0" * 64, len(raw)
            )

    def test_rejects_truncated_gzip(self):
        raw, compressed, digest, diff_id = self.fixture()
        with self.assertRaises(ValueError):
            self.stream(
                compressed[:-8], digest, len(compressed),
                diff_id, len(raw)
            )

    def test_rejects_trailing_gzip_data(self):
        raw, compressed, digest, diff_id = self.fixture()
        with self.assertRaises(ValueError):
            self.stream(
                compressed + b"trailing", digest,
                len(compressed) + 8, diff_id, len(raw)
            )

    def test_rejects_decompression_limit(self):
        raw, compressed, digest, diff_id = self.fixture()
        with self.assertRaises(ValueError):
            self.stream(
                compressed, digest, len(compressed),
                diff_id, len(raw) - 1
            )

    def test_rejects_compressed_size_mismatch(self):
        raw, compressed, digest, diff_id = self.fixture()
        with self.assertRaises(ValueError):
            self.stream(
                compressed, digest, len(compressed) + 1,
                diff_id, len(raw)
            )

    def test_rejects_corrupted_gzip_checksum(self):
        raw, compressed, digest, diff_id = self.fixture()
        damaged = bytearray(compressed)
        damaged[-8] ^= 1
        with self.assertRaises(ValueError):
            self.stream(
                bytes(damaged), digest, len(damaged),
                diff_id, len(raw)
            )

    def test_rejects_writer_without_progress(self):
        raw, compressed, digest, diff_id = self.fixture()

        class StalledWriter:
            def write(self, data):
                return 0

        with self.assertRaises(OSError):
            MODULE.stream_verified_oci_layer_to_tar(
                io.BytesIO(compressed),
                StalledWriter(),
                digest,
                len(compressed),
                diff_id,
                len(raw),
            )


if __name__ == "__main__":
    unittest.main()
