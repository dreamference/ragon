"""`scripts/gas_price_sim.py`: the gas price's scheduler model (specs/DREAMFERENCE_GAS_PRICE.md §9).

The model must first reproduce the measured rows under today's rules, or its gas-price rows mean nothing;
then the four rules must hold in what it does: a higher price first, arrival order within one price,
quota drawn at tokens times price, and lower-priced work waiting while higher-priced work is ready.
"""

import importlib.util
import pathlib

import pytest

ROOT = pathlib.Path(__file__).resolve().parent.parent


def load():
    spec = importlib.util.spec_from_file_location(
        "gas_price_sim", ROOT / "scripts" / "gas_price_sim.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


SIM = load()


def by_size(summary, size):
    return [c for c in summary["conversations"] if c["size"] == size]


def test_todays_rules_reproduce_the_measured_heavy_rows():
    # Measured with today's rules, three repetitions, the first 1200 s: output 52.1-52.8 tok/s;
    # cold first tokens 30K 132-340 s, 100K 766-770 and 1198-1212 s, 180K 2054-2108 and 2948-2969 s.
    s = SIM.simulate("heavy", "1/1", "today")
    assert s["output_tok_s_first_1200"] == pytest.approx(52.5, rel=0.1)
    first_100k = [c["cold_first_token_s"] for c in by_size(s, 100000)]
    first_180k = [c["cold_first_token_s"] for c in by_size(s, 180000)]
    assert first_100k == pytest.approx([768, 1205], rel=0.15)
    assert first_180k == pytest.approx([2080, 2958], rel=0.2)


def test_todays_rules_reproduce_the_measured_ordinary_output():
    # Measured: 48.5-51.7 tok/s over the first 1200 s; 2K later-turn median 16.6-17.2 s.
    s = SIM.simulate("ordinary", "1/1", "today")
    assert 46 <= s["output_tok_s_first_1200"] <= 55
    assert all(12 <= c["later_median_s"] <= 20 for c in by_size(s, 2000))


def test_a_higher_price_is_served_first():
    s = SIM.simulate("heavy", "1/2", "gas", window=1200)
    priced = [c["cold_first_token_s"] for c in s["conversations"] if c["price"] == 2]
    assert all(t is not None for t in priced)
    # The 180K conversations arrived last and at price 2; no price-1 30K or 100K turn starts before them.
    for c in s["conversations"]:
        if c["price"] == 1 and c["size"] >= 30000:
            assert c["cold_first_token_s"] is None or c["cold_first_token_s"] > max(priced)


def test_within_one_price_requests_are_served_in_arrival_order():
    s = SIM.simulate("heavy", "1/1", "gas", window=1200)
    firsts = [c["cold_first_token_s"] for c in s["conversations"]]
    assert all(t is not None for t in firsts)
    assert firsts == sorted(firsts)


def test_quota_is_tokens_times_price():
    s = SIM.simulate("ordinary", "mixed", "gas", window=600)
    for c in s["conversations"]:
        assert c["quota_used"] == c["tokens"] * c["price"]
    assert any(c["price"] == 2 and c["quota_used"] > 0 for c in s["conversations"])


def test_price_one_waits_while_price_two_work_is_always_ready():
    # A price-2 conversation that sends its next turn as soon as the last one ends leaves the price-1 one,
    # though it arrived a second earlier, without a token: no aging, by the owner's rule.
    s = SIM.simulate("both180", "1/2", "gas", window=1200)
    cheap = [c for c in s["conversations"] if c["price"] == 1]
    assert cheap and all(c["cold_first_token_s"] is None for c in cheap)


def test_unknown_names_are_refused():
    with pytest.raises(ValueError):
        SIM.simulate("heavy", "1/1", "aging")
    with pytest.raises(ValueError):
        SIM.prices_for("heavy", "3/1")
