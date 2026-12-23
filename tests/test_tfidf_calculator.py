"""Tests for the TF-IDF calculator's tokenizer and multi-document weighting.

Covers CamelCase/snake_case tokenization, smoothed IDF and ranking order
across a corpus, and the empty-document and empty-query edge cases.
"""

import math

from dreamference.context_engine.tfidf_calculator import TFIDFCalculator


class TestTokenize:
    """tokenize() splits identifiers into normalized sub-words."""

    def test_camel_case_splits_into_sub_words_and_keeps_whole_word(self) -> None:
        tokens = TFIDFCalculator.tokenize("DreamferenceConfig value")
        assert "dreamference" in tokens
        assert "config" in tokens
        assert "dreamferenceconfig" in tokens
        assert "value" in tokens

    def test_snake_case_and_single_char_tokens_are_dropped(self) -> None:
        tokens = TFIDFCalculator.tokenize("my_var x a")
        assert "my_var" in tokens
        assert "my" not in tokens
        assert "x" not in tokens
        assert "a" not in tokens

    def test_mixed_case_with_digits_splits_at_case_boundaries(self) -> None:
        tokens = TFIDFCalculator.tokenize("myVar2")
        assert "my" in tokens
        assert "var2" in tokens
        assert "myvar2" in tokens

    def test_empty_text_yields_no_tokens(self) -> None:
        assert TFIDFCalculator.tokenize("") == []
        assert TFIDFCalculator.tokenize("  !! ") == []


class TestComputeMatrix:
    """compute_matrix() weighs tokens with smoothed IDF across a corpus."""

    def test_empty_corpus_keeps_the_vocabulary_but_weighs_nothing(self) -> None:
        idf, index = TFIDFCalculator.compute_matrix({}, {"a", "b"})
        assert idf == {}
        assert index == {"a": {}, "b": {}}

    def test_rare_token_scores_higher_than_common_one(self) -> None:
        docs = {"f1.py": ["alpha", "shared"], "f2.py": ["shared"], "f3.py": ["shared"]}
        idf, _ = TFIDFCalculator.compute_matrix(docs, {"alpha", "shared"})
        assert idf["alpha"] > idf["shared"]

    def test_idf_is_smoothed_and_tf_normalizes_by_length(self) -> None:
        docs = {"one.py": ["t", "t", "other"], "two.py": ["t", "u"]}
        idf, index = TFIDFCalculator.compute_matrix(docs, {"t", "other"})
        # df(t)=2, df(other)=1; idf=log((N+1)/(df+1))+1
        idf_t = math.log(3 / 3) + 1
        idf_other = math.log(3 / 2) + 1
        assert idf["t"] == idf_t
        assert idf["other"] == idf_other
        assert index["t"]["one.py"] == (2 / 3) * idf_t
        assert index["t"]["two.py"] == 0.5 * idf_t
        assert index["other"]["one.py"] == (1 / 3) * idf_other

    def test_document_order_ranked_by_relevance(self) -> None:
        docs = {
            "strong.py": ["query", "word", "word"],
            "weak.py": ["query", "noise"],
            "noise.py": ["noise", "junk"],
        }
        idf, index = TFIDFCalculator.compute_matrix(docs, {"query", "word", "noise", "junk"})
        # query: df=2 of 3 docs; tf in strong=1/3, in weak=1/2
        q_idf = idf["query"]
        assert list(index["query"]) == ["strong.py", "weak.py"]
        assert index["query"]["weak.py"] > index["query"]["strong.py"]
        assert index["query"]["strong.py"] == (1 / 3) * q_idf
        assert index["query"]["weak.py"] == 0.5 * q_idf
        assert "noise.py" not in index["query"]

    def test_single_document_gives_the_highest_idf(self) -> None:
        docs = {"one.py": ["solo", "shared"], "two.py": ["shared"]}
        idf, index = TFIDFCalculator.compute_matrix(docs, {"solo", "shared"})
        # Smoothed: log((2 + 1) / (df + 1)) + 1, so df=1 -> log(1.5) + 1 > df=2 -> 1.0
        assert idf["solo"] == math.log(1.5) + 1
        assert idf["solo"] > idf["shared"]
        assert set(index["solo"]) == {"one.py"}
