from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests/container"))

import recipe  # noqa: E402


def page(*blocks):
    return "\n\n".join(f"```sh\n{block}\n```" for block in blocks) + "\n"


class RecipeTests(unittest.TestCase):
    def test_returns_blocks_in_page_order_with_nodes_and_expected_words(self):
        text = "Intro text.\n\n" + page(
            "# example: first run=a\n# expect: ready\nfleet one",
            "# example: second run=both\nfleet two\nfleet three",
            "# example: third run=b\nfleet four",
        )
        blocks = recipe.parse(text)
        self.assertEqual([block.name for block in blocks], ["first", "second", "third"])
        self.assertEqual([block.nodes for block in blocks],
                         [("alpha",), ("alpha", "beta"), ("beta",)])
        self.assertEqual(blocks[0].expect, ("ready",))
        self.assertEqual(blocks[0].command, "fleet one")
        self.assertEqual(blocks[1].command, "fleet two\nfleet three")
        self.assertEqual(blocks[1].expect, ())

    def test_rejects_an_unmarked_block(self):
        with self.assertRaisesRegex(recipe.RecipeError, "no marker"):
            recipe.parse(page("# example: first run=a\nfleet one", "fleet two"))

    def test_rejects_a_marker_that_is_not_the_first_line(self):
        with self.assertRaisesRegex(recipe.RecipeError, "no marker"):
            recipe.parse(page("fleet one\n# example: first run=a"))

    def test_rejects_an_unknown_marker_word(self):
        for marker in ("# example: first run=c", "# example: first run=", "# example: first runs=a",
                       "# example: first"):
            with self.subTest(marker=marker), self.assertRaises(recipe.RecipeError):
                recipe.parse(page(marker + "\nfleet one"))

    def test_rejects_a_duplicate_name(self):
        text = page("# example: same run=a\nfleet one", "# example: same not-run: shown only\nfleet two")
        with self.assertRaisesRegex(recipe.RecipeError, "duplicate"):
            recipe.parse(text)

    def test_rejects_a_run_block_with_no_command(self):
        for body in ("# example: empty run=a", "# example: empty run=a\n# expect: ready",
                     "# example: empty run=b\n\n# only a comment"):
            with self.subTest(body=body), self.assertRaisesRegex(recipe.RecipeError, "no command"):
                recipe.parse(page(body))

    def test_rejects_a_not_run_block_without_a_reason(self):
        with self.assertRaises(recipe.RecipeError):
            recipe.parse(page("# example: shown not-run:\nfleet one"))

    def test_rejects_a_page_without_blocks_and_an_unclosed_fence(self):
        with self.assertRaises(recipe.RecipeError):
            recipe.parse("Only prose.\n")
        with self.assertRaisesRegex(recipe.RecipeError, "never closed"):
            recipe.parse("```sh\n# example: first run=a\nfleet one\n")

    def test_reports_the_not_run_blocks_with_their_reasons(self):
        blocks = recipe.parse(page(
            "# example: install not-run: needs a network\ncargo install fleet",
            "# example: status run=a\nfleet hosts list",
            "# example: keygen not-run: key generation is shown for the reader\nssh-keygen -t ed25519",
        ))
        self.assertEqual(recipe.not_run(blocks), [
            ("install", "needs a network"),
            ("keygen", "key generation is shown for the reader"),
        ])
        self.assertEqual([block.runs for block in blocks], [False, True, False])

    def test_tilde_fences_and_longer_fences_hold_their_contents(self):
        text = "~~~toml\n# example: config run=a\nkey = 1\n~~~\n\n````sh\n# example: other run=b\n```\nfleet\n````\n"
        blocks = recipe.parse(text)
        self.assertEqual([block.name for block in blocks], ["config", "other"])
        self.assertEqual(blocks[1].command, "```\nfleet")


if __name__ == "__main__":
    unittest.main()
