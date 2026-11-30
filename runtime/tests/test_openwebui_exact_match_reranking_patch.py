"""Regression tests for exact-identifier evidence preservation."""
import ast
import hashlib
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "payload/patches/open-webui/v0.13.5/patched-utils.py"
PATCH = ROOT / "payload/patches/open-webui/v0.13.5/retrieval-utils.patch"
REL = Path("app/backend/open_webui/retrieval/utils.py")


class ExactMatchTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with tempfile.TemporaryDirectory() as td:
            target = Path(td) / REL
            target.parent.mkdir(parents=True)
            patched = SOURCE.read_bytes()
            if hashlib.sha256(patched).hexdigest() != "71db8bf9aea2c6b96e0370eefb22808c5d61b480f067735cb2c53bc8b9ebaa0d":
                raise AssertionError("Patched module mismatch")
            if hashlib.sha256(PATCH.read_bytes()).hexdigest() != "c68079b473a4dc58dd1f8d267a52bcc1eed49712b01784df01355b06280cc76d":
                raise AssertionError("Patch checksum mismatch")
            target.write_bytes(patched)
            subprocess.run(
                ["git", "apply", "--reverse", str(PATCH)],
                cwd=td, check=True, capture_output=True
            )
            if hashlib.sha256(target.read_bytes()).hexdigest() != "8de1b09f5dd92580434d99f8b6e78357b399163beb14f276c088b4b3d7e81568":
                raise AssertionError("Upstream checksum mismatch")
            subprocess.run(["git", "apply", str(PATCH)], cwd=td,
                           check=True, capture_output=True)
            if target.read_bytes() != patched:
                raise AssertionError("Reapplied patch mismatch")
            code = target.read_text()
        tree = ast.parse(code)
        functions = [
            n for n in tree.body
            if isinstance(n, ast.FunctionDef)
            and n.name in ("daia_bm25_tokens",
                           "daia_prioritize_exact_matches")
        ]
        assert len(functions) == 2
        cls.ns = {"CHUNK_HASH_KEY": "_chunk_hash"}
        exec(compile(ast.Module(body=functions, type_ignores=[]),
                     "<rerank>", "exec"), cls.ns)
        cls.code = code

    def test_exact_passage_survives(self):
        docs = [
            (SimpleNamespace(metadata={"_chunk_hash": str(i)}), 1-i*.05)
            for i in range(10)
        ]
        originals = {str(i): "unrelated text" for i in range(10)}
        originals["9"] = "The lspci(8) command identifies PCI hardware."
        result = self.ns["daia_prioritize_exact_matches"](
            docs, "Find the exact word lspci in Debian Reference", originals
        )
        self.assertEqual(result[0], docs[9])
        self.assertEqual(len(result[:5]), 5)

    def test_ordinary_query_unchanged(self):
        docs = [
            (SimpleNamespace(metadata={"_chunk_hash": str(i)}), 1-i*.1)
            for i in range(3)
        ]
        result = self.ns["daia_prioritize_exact_matches"](
            docs, "How can I inspect hardware?", {"2": "lspci"}
        )
        self.assertEqual(result, docs)

    def test_filename_only_not_evidence(self):
        docs = [
            (SimpleNamespace(metadata={"_chunk_hash": "a"}), .9),
            (SimpleNamespace(metadata={"_chunk_hash": "b"}), .5),
        ]
        result = self.ns["daia_prioritize_exact_matches"](
            docs, "Find the exact word lspci",
            {"a": "ordinary text", "b": "ordinary text"}
        )
        self.assertEqual(result, docs)

    def test_identifier_token_boundaries(self):
        tokens = self.ns["daia_bm25_tokens"]
        self.assertIn("lspci", tokens("lspci(8)"))
        self.assertNotIn("lspci", tokens("mylspciwrapper"))

    def test_threshold_and_top_k_preserved(self):
        self.assertIn("if self.r_score:", self.code)
        self.assertIn("if s >= self.r_score", self.code)
        self.assertIn("result[: self.top_n]", self.code)
        self.assertIn("top_n=k_reranker", self.code)
        self.assertIn("r_score=r", self.code)
        self.assertIn("id_key=CHUNK_HASH_KEY", self.code)


if __name__ == "__main__":
    unittest.main()
