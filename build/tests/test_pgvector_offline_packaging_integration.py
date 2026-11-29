import unittest
from pathlib import Path
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
BUILDER = ROOT / "build" / "build-payload.sh"
FETCHER = ROOT / "build" / "fetch-oci-image.py"


class PgvectorOfflinePackagingIntegrationTests(unittest.TestCase):
    def test_packaging_uses_explicit_local_archive(self):
        text = BUILDER.read_text()

        self.assertIn(
            '"$DAIA_PGVECTOR_IMAGE_ABS"',
            text,
        )
        self.assertIn(
            '"opt/daia/payload/images/pgvector.tar"',
            text,
        )
        self.assertIn(
            '"PostgreSQL pgvector container image staged successfully."',
            text,
        )

    def test_packaging_does_not_invoke_oci_downloader(self):
        text = BUILDER.read_text()

        self.assertNotIn(
            "fetch-oci-image.py",
            text,
        )
        self.assertNotIn(
            "acquire_pgvector_offline_image",
            text,
        )

    def test_missing_archive_is_not_silently_downloaded(self):
        text = BUILDER.read_text()

        self.assertIn("stage_verified_artifact", text)
        self.assertIn(
            '"$DAIA_PGVECTOR_IMAGE_ABS"',
            text,
        )

        self.assertNotIn(
            "docker pull",
            text,
        )
        self.assertNotIn(
            "skopeo copy",
            text,
        )


if __name__ == "__main__":
    unittest.main()
