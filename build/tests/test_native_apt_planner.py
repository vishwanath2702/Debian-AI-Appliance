import importlib.util
from pathlib import Path
from types import SimpleNamespace as NS
import unittest

import apt_pkg

PATH = (
    Path(__file__).resolve().parents[1]
    / "native-apt-planner.py"
)

spec = importlib.util.spec_from_file_location(
    "native_apt_planner_test", PATH
)
P = importlib.util.module_from_spec(spec)
spec.loader.exec_module(P)

apt_pkg.init()


def origin(**changes):
    fields = {
        "trusted": True,
        "origin": "Debian",
        "archive": "stable",
        "component": "main",
    }
    fields.update(changes)
    return NS(**fields)


def version(number="2.0", **changes):
    fields = {
        "version": number,
        "architecture": "amd64",
        "origins": [origin()],
    }
    fields.update(changes)
    return NS(**fields)


def package(**changes):
    fields = {
        "name": "hello",
        "installed": None,
        "candidate": version(),
        "marked_delete": False,
        "marked_downgrade": False,
        "marked_install": True,
        "marked_upgrade": True,
    }
    fields.update(changes)
    return NS(**fields)


class NativeAPTPlannerTests(unittest.TestCase):

    def classify(self, item):
        return P.classify_change(
            item, apt_pkg.version_compare
        )

    def test_new_install_classification(self):
        result = self.classify(package())
        self.assertEqual(result["action"], "install")
        self.assertIsNone(result["installed_version"])

    def test_upgrade_classification(self):
        result = self.classify(
            package(installed=version("1.0"))
        )
        self.assertEqual(result["action"], "upgrade")

    def test_removal_rejected(self):
        with self.assertRaises(ValueError):
            self.classify(package(marked_delete=True))

    def test_downgrade_flag_rejected(self):
        with self.assertRaises(ValueError):
            self.classify(package(marked_downgrade=True))

    def test_downgrade_version_rejected(self):
        with self.assertRaises(ValueError):
            self.classify(
                package(installed=version("3.0"))
            )

    def test_unchanged_version_rejected(self):
        with self.assertRaises(ValueError):
            self.classify(
                package(installed=version("2.0"))
            )

    def test_untrusted_origin_rejected(self):
        with self.assertRaises(ValueError):
            P.validate_candidate(version(
                origins=[origin(trusted=False)]
            ))

    def test_third_party_origin_rejected(self):
        with self.assertRaises(ValueError):
            P.validate_candidate(version(
                origins=[origin(origin="Third Party")]
            ))

    def test_mixed_origins_rejected(self):
        with self.assertRaises(ValueError):
            P.validate_candidate(version(
                origins=[
                    origin(),
                    origin(origin="Third Party"),
                ]
            ))

    def test_status_origin_ignored(self):
        P.validate_candidate(version(
            origins=[
                origin(),
                origin(
                    trusted=False,
                    origin="",
                    archive="now",
                    component="now",
                ),
            ]
        ))

    def test_status_only_rejected(self):
        with self.assertRaises(ValueError):
            P.validate_candidate(version(
                origins=[origin(archive="now")]
            ))

    def test_foreign_architecture_rejected(self):
        with self.assertRaises(ValueError):
            P.validate_candidate(version(
                architecture="arm64"
            ))

    def test_architecture_all_accepted(self):
        P.validate_candidate(version(
            architecture="all"
        ))

    def test_missing_candidate_rejected(self):
        with self.assertRaises(ValueError):
            P.validate_candidate(None)

    def test_backports_version_selection(self):
        backports = origin(
            origin="Debian Backports",
            archive="stable-backports",
        )

        item = NS(
            name="rustc",
            versions=[
                version("1.85.1"),
                version("1.99.1", origins=[backports]),
                version("1.98.0", origins=[backports]),
            ],
        )

        selected = P.select_backports(
            item, apt_pkg.version_compare
        )

        self.assertEqual(selected.version, "1.99.1")

    def test_missing_backports_rejected(self):
        item = NS(name="rustc", versions=[version()])

        with self.assertRaises(ValueError):
            P.select_backports(
                item, apt_pkg.version_compare
            )

    def test_broken_transaction_rejected(self):
        cache = NS(broken_count=1)

        with self.assertRaises(ValueError):
            P.collect_plan(
                cache, apt_pkg.version_compare
            )

    def test_duplicate_transaction_rejected(self):
        cache = NS(
            broken_count=0,
            get_changes=lambda: [package(), package()],
        )

        with self.assertRaises(ValueError):
            P.collect_plan(
                cache, apt_pkg.version_compare
            )

    def test_empty_transaction_rejected(self):
        cache = NS(
            broken_count=0,
            get_changes=lambda: [],
        )

        with self.assertRaises(ValueError):
            P.collect_plan(
                cache, apt_pkg.version_compare
            )

    def test_transaction_sorted(self):
        cache = NS(
            broken_count=0,
            get_changes=lambda: [
                package(name="zlib"),
                package(name="hello"),
            ],
        )

        result = P.collect_plan(
            cache, apt_pkg.version_compare
        )

        self.assertEqual(
            [item["package"] for item in result["packages"]],
            ["hello", "zlib"],
        )


if __name__ == "__main__":
    unittest.main()
