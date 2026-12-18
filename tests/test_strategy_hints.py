"""`StrategyHints` (night_shift/strategy_hints.py): resolving a hint set, per-attempt hints, appending.

Pure functions off the real machine: nothing here spawns a process or touches a server.
"""

from dreamference.night_shift.strategy_hints import DEFAULT_HINTS, HINT_INTRO, StrategyHints

# -- resolve --------------------------------------------------------------------------------------


def test_resolve_off_spellings_yield_no_hints():
    """None, False and 'off' all mean the hints are off."""
    assert StrategyHints.resolve(None) == ()
    assert StrategyHints.resolve(False) == ()
    assert StrategyHints.resolve("off") == ()


def test_resolve_on_spellings_yield_the_default_set():
    """True and the built-in spellings all mean `DEFAULT_HINTS`."""
    assert StrategyHints.resolve(True) == DEFAULT_HINTS
    assert StrategyHints.resolve("on") == DEFAULT_HINTS
    assert StrategyHints.resolve("default") == DEFAULT_HINTS


def test_resolve_a_custom_list_strips_and_drops_blank_entries():
    """A list (or tuple) is the hint set in force: stripped, blanks dropped, order kept."""
    assert StrategyHints.resolve([" Go slow. ", "  Check twice. ", "   ", 3]) == (
        "Go slow.",
        "Check twice.",
        "3",
    )
    assert StrategyHints.resolve(("one", "two")) == ("one", "two")
    assert StrategyHints.resolve([]) == ()


# -- hint_for -------------------------------------------------------------------------------------


def test_hint_for_attempt_one_and_empty_hints_yield_none():
    """Attempt 1 stays the single-run baseline; with no hints no attempt gets one."""
    assert StrategyHints.hint_for(1, ("a", "b")) is None
    assert StrategyHints.hint_for(2, ()) is None
    assert StrategyHints.hint_for(4, ()) is None


def test_hint_for_wraps_round_from_attempt_two():
    """Attempt k (k >= 2) gets hint (k - 2) of the set, wrapping round."""
    hints = ("a", "b", "c")
    assert [StrategyHints.hint_for(k, hints) for k in range(1, 8)] == [
        None,
        "a",
        "b",
        "c",
        "a",
        "b",
        "c",
    ]


# -- append ---------------------------------------------------------------------------------------


def test_append_keeps_the_prompt_prefix_and_appends_the_hint():
    """A hint comes after the prompt, introduced by `HINT_INTRO`; without one the prompt is whole."""
    prompt = "Do the thing."
    assert StrategyHints.append(prompt, None) == prompt
    assert StrategyHints.append(prompt, "Go slow.") == f"{prompt}{HINT_INTRO}Go slow."
    # The original prefix is byte-identical before the introduction.
    hinted = StrategyHints.append(prompt, DEFAULT_HINTS[0])
    assert hinted.startswith(prompt)
    assert hinted == prompt + HINT_INTRO + DEFAULT_HINTS[0]
