"""A command's card on the phone: a yes runs it once, a no runs nothing, and nobody else decides.

A paired chat on a node with accounts asks for desk work; the model wants to run a command outside the
sandbox. The bridge, the web server and the app-server are the built ones, so the command really runs
or really does not. Run with RAGON_MESSENGER_BIN pointing to a built release executable, `ragon-signal`
beside it. Tracker #6863.
"""

import json
import subprocess

import messenger_people as people
import pytest
from messenger_node import until
from messenger_people import RUN, runs

pytestmark = pytest.mark.installed_binary

APPROVE, DECLINE = "Approve once", "Decline"
CARD = "wants to run"


def desk(node):
    """A question for desk work whose command needs an approval."""
    return "/desk " + node.question(RUN)


@pytest.fixture
def telegram_node(claim, tmp_path):
    """A node with a paired Telegram chat that may do desk work."""
    with people.running(claim, tmp_path) as node, people.Telegram() as telegram:
        people.allow_desk_work(node, tmp_path)
        node.start_telegram(telegram, claim())
        node.pair("telegram", telegram)
        yield node, telegram


def ask_for_command(node, telegram):
    """Asks for desk work and returns the question and the card that came."""
    before = len(telegram.calls("sendMessage", CARD))
    question = desk(node)
    telegram.say(question)
    until(lambda: len(telegram.calls("sendMessage", CARD)) > before, 30, "no card came")
    return question, telegram.calls("sendMessage", CARD)[-1]


def test_a_telegram_card_runs_the_command_once_after_a_yes_only(telegram_node):
    node, telegram = telegram_node
    question, card = ask_for_command(node, telegram)
    telegram.press(card, APPROVE, user=8)  # nobody paired this one
    wrong_topic = dict(card, message_thread_id=999)
    assert wrong_topic != card
    telegram.press(wrong_topic, APPROVE)
    telegram.press(card, DECLINE)
    telegram.wait_for_call("editMessageText", "Declined.")
    telegram.wait_for(node.reply_to(question))
    assert runs(node) == 0

    question, card = ask_for_command(node, telegram)
    assert runs(node) == 0, "it ran before the answer"
    telegram.press(card, APPROVE)
    telegram.wait_for_call("editMessageText", "Approved.")
    telegram.wait_for(node.reply_to(question))
    assert runs(node) == 1

    telegram.press(card, APPROVE)
    telegram.wait_for("That request is no longer open.")
    assert runs(node) == 1


def test_a_telegram_card_of_an_earlier_pairing_runs_nothing(telegram_node):
    node, telegram = telegram_node
    _, card = ask_for_command(node, telegram)
    (binding,) = node.account("GET", "/ragon/v1/bindings")["bindings"]
    node.account("DELETE", f"/ragon/v1/bindings/{binding['id']}")
    telegram.say(f"/pair {node.code('telegram')}")
    telegram.wait_for("Paired to alice")
    telegram.press(card, APPROVE)
    telegram.wait_for_call("editMessageText", "Not sent")
    question, card = ask_for_command(node, telegram)
    assert runs(node) == 0
    telegram.press(card, APPROVE)
    telegram.wait_for(node.reply_to(question))
    assert runs(node) == 1


def test_a_card_that_telegram_does_not_take_is_declined(telegram_node):
    node, telegram = telegram_node
    telegram.refuses = lambda method, body: method == "sendMessage" and "reply_markup" in body
    question = desk(node)
    telegram.say(question)
    telegram.wait_for("could not be shown here, so it was declined")
    telegram.wait_for(node.reply_to(question))
    assert runs(node) == 0
    telegram.refuses = lambda _method, _body: False
    after = node.question()
    telegram.say(after)
    telegram.wait_for(node.reply_to(after))


@pytest.mark.parametrize(
    ("answer", "ran"),
    [
        ("✅\ufe0f", 1),
        ("❌", 0),
        ("> an older line\n\nyes", 1),
        ("> an older line\n\nno", 0),
    ],
    ids=["check-mark", "cross", "typed-yes-in-a-reply", "typed-no"],
)
def test_a_matrix_answer_decides_about_the_command(claim, tmp_path, answer, ran):
    with people.running(claim, tmp_path) as node:
        people.allow_desk_work(node, tmp_path)
        matrix = people.start_matrix(node)
        question = desk(node)
        matrix.say(question)
        card, _ = matrix.wait_for(CARD)
        assert runs(node) == 0, "it ran before the answer"
        if answer[0] in "✅❌":
            matrix.react(card, answer)
        else:
            matrix.say(answer, reply_to=card)
        matrix.wait_for("Approved." if ran else "Declined.")
        matrix.wait_for(node.reply_to(question))
        assert runs(node) == ran


def test_a_discord_button_decides_about_the_command(claim, tmp_path):
    with people.running(claim, tmp_path) as node, people.Discord(tmp_path / "tls") as discord:
        people.allow_desk_work(node, tmp_path)
        people.start_discord(node, discord)
        for button, ran in ((DECLINE, 0), (APPROVE, 1)):
            question = desk(node)
            discord.say(question)
            card = discord.wait_until_said(CARD)
            assert runs(node) == 0, "it ran before the answer"
            discord.press(card, APPROVE, user="200000000000000008")  # unpaired
            discord.press(card, button)
            discord.wait_until_said(node.reply_to(question))
            assert runs(node) == ran
            discord.shown.clear()


@pytest.mark.parametrize(("word", "ran"), [("NO", 0), ("YES", 1)])
def test_the_owners_word_on_signal_decides_about_the_command(claim, tmp_path, word, ran):
    with people.running(claim, tmp_path) as node, people.Signal(tmp_path / "signal") as signal:
        people.allow_desk_work(node, tmp_path)
        signal.start(node)
        question = desk(node)
        signal.say(question)
        signal.wait_for("Reply YES or NO.")
        signal.write("somebody-else", "YES")
        signal.say("/status")
        signal.wait_for("Waiting for your YES or NO.")
        assert runs(node) == 0, "somebody else's YES counted"
        signal.say(word)
        signal.wait_for(node.reply_to(question))
        assert runs(node) == ran
        signal.say(word)  # nothing is open any more: it is a message like any other
        signal.wait_for(node.reply_to(question))
        assert runs(node) == ran


@pytest.mark.parametrize("messenger", ["matrix", "discord"])
def test_a_night_task_is_queued_after_a_yes_only(claim, tmp_path, messenger):
    project = tmp_path / "project"
    git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.test", "-C", str(project)]
    subprocess.run(["git", "init", "-q", str(project)], check=True)
    subprocess.run([*git, "commit", "-q", "--allow-empty", "-m", "start"], check=True)
    settings = f"night_repos = [{json.dumps(str(project))}]\n"
    with (
        people.running(claim, tmp_path, settings=settings) as node,
        people.Discord(tmp_path / "tls") as discord,
    ):
        tasks = node.codex_home / "night" / "tasks"
        if messenger == "matrix":
            matrix = people.start_matrix(node)
            say, shown, wait_for = matrix.say, matrix.server.shown, matrix.wait_for
        else:
            people.start_discord(node, discord)
            say, shown, wait_for = discord.say, discord.shown, discord.wait_until_said
        for yes in (False, True):
            say("/night add Tidy the list.")
            card = wait_for("Queue this for Night Shift")
            assert not list(tasks.glob("*.json")), "queued before the answer"
            if messenger == "matrix":
                matrix.react(card[0], "✅" if yes else "❌")
            else:
                labels = [key["label"] for row in card["components"] for key in row["components"]]
                discord.press(card, labels[0 if yes else -1])
            wait_for("Queued " if yes else "Not queued.")
            shown.clear()
        assert len(list(tasks.glob("*.json"))) == 1
