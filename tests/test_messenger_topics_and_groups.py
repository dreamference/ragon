"""Topics and groups: every question gets its own answer where it was asked, and a stranger's has no tools.

On a node with accounts, through the built bridge, web server and app-server; only the messengers, the
forge and the model are stand-ins. In a group the paired owner's tag runs on the node's own link, and a
tag of somebody nobody named on the answers-only link. A named member's task works in the group's own
folder, on a messenger whose groups may have one. Run with RAGON_MESSENGER_BIN pointing to a built
release executable, `ragon-signal` beside it. Tracker #6866.
"""

import json

import messenger_people as people
import pytest
from messenger_node import HOLD, until
from messenger_people import RICH, RUN, first_words

pytestmark = pytest.mark.installed_binary

GROUPS = "{}_groups = true\n[features]\nmessenger_groups = true\n"


def assert_separate(node, member, stranger):
    """The stranger's turn has no tool that acts and nothing of the member's, and the other way round."""
    asked, strange = people.requests_with(node, member), people.requests_with(node, stranger)
    assert asked and strange, "a question did not reach the model"
    assert people.question_id(member) not in json.dumps(strange)
    assert people.question_id(stranger) not in json.dumps(asked)
    tools = {tool.get("name") or tool["type"] for each in strange for tool in each.get("tools", [])}
    acting = {"exec_command", "shell_command", "write_stdin", "apply_patch", "automation_update"}
    assert not tools & acting, f"a stranger's turn may act: {sorted(tools)}"


def test_two_telegram_topics_stream_at_once_and_finish_in_their_own(claim, tmp_path):
    with people.running(claim, tmp_path) as node, people.Telegram() as telegram:
        node.start_telegram(telegram, claim())
        node.pair("telegram", telegram)
        asked = {topic: node.question(f"{HOLD} {RICH}") for topic in (71, 72)}
        for topic, question in asked.items():
            telegram.say(question, **telegram.place(telegram.PHONE, topic))
        until(lambda: len(node.server.waiting) == 2, 30, "the two answers were not open at once")
        for topic, question in asked.items():
            draft = telegram.wait_for_draft(first_words(question))
            assert draft["message_thread_id"] == topic
            assert not telegram.finished(people.question_id(question)), (
                "finished before the model was"
            )
        node.server.release.set()
        for topic, question in asked.items():
            until(
                lambda q=question: telegram.finished(node.reply_to(q)), 30, "an answer is missing"
            )
            parts = telegram.finished("")
            there = [part for part in parts if part.get("message_thread_id") == topic]
            said = json.dumps(there)
            for piece in (
                first_words(question),
                "Plan",
                "row 19",
                "echo done",
                node.reply_to(question),
            ):
                assert piece in said, f"{piece!r} is not in topic {topic}"
            assert all(
                people.question_id(question) not in json.dumps(p) for p in parts if p not in there
            )


def test_the_main_telegram_chat_finds_a_topic_when_its_own_was_deleted(claim, tmp_path):
    with people.running(claim, tmp_path) as node, people.Telegram() as telegram:
        node.start_telegram(telegram, claim())
        node.pair("telegram", telegram)
        topics, threads = [], []
        for step in ("first", "deleted", "new"):
            if step == "deleted":
                telegram.gone.add(topics[-1])
            elif step == "new":
                telegram.say("/new")
                telegram.wait_for("A new thread: ask here.")
            question = node.question()
            telegram.say(question)
            topics.append(telegram.wait_for(node.reply_to(question))["message_thread_id"])
            [request] = people.requests_with(node, question)[:1]
            threads.append(request["prompt_cache_key"])
        assert len(set(topics)) == 3 and len(set(threads)) == 3
        assert not {None} & {*topics, *threads}


def test_a_telegram_group_answers_its_owner_and_a_stranger_apart(claim, tmp_path):
    settings = GROUPS.format("telegram")
    with people.running(claim, tmp_path, settings=settings) as node, people.Telegram() as telegram:
        node.ragon("chat", "telegram", "group", "allow", str(telegram.GROUP), "Team")
        node.start_telegram(telegram, claim())
        node.pair("telegram", telegram)
        member, stranger = node.question(), node.question("And of Spain?")
        telegram.tag(member, user=telegram.PHONE, topic=61)
        telegram.tag(stranger, user=8, topic=62)
        for question, topic in ((member, 61), (stranger, 62)):
            until(
                lambda q=question: telegram.finished(node.reply_to(q)), 30, "an answer is missing"
            )
            [answer] = telegram.finished(node.reply_to(question))
            assert (answer["chat_id"], answer["message_thread_id"]) == (telegram.GROUP, topic)
        assert_separate(node, member, stranger)


def test_a_discord_channel_answers_its_owner_and_a_stranger_apart(claim, tmp_path):
    settings = GROUPS.format("discord")
    with (
        people.running(claim, tmp_path, settings=settings) as node,
        people.Discord(tmp_path / "tls") as discord,
    ):
        node.ragon("chat", "discord", "group", "allow", discord.CHANNEL, "Team")
        people.start_discord(node, discord)
        discord.join_server()
        member, stranger = node.question(), node.question("And of Spain?")
        discord.tag(member, user=discord.PHONE)
        discord.tag(stranger, user="200000000000000008")
        for question in (member, stranger):
            discord.wait_until_said(node.reply_to(question), discord.CHANNEL)
        assert_separate(node, member, stranger)


def test_a_matrix_room_answers_its_owner_and_a_stranger_apart(claim, tmp_path):
    with people.running(claim, tmp_path, settings=GROUPS.format("matrix")) as node:
        node.ragon("chat", "matrix", "group", "allow", people.MatrixRooms.TEAM, "Team")
        matrix = people.start_matrix(node)
        member, stranger = node.question(), node.question("And of Spain?")
        matrix.tag(member, user=matrix.MEMBER)
        matrix.tag(stranger, user=matrix.STRANGER)
        for question in (member, stranger):
            matrix.wait_for(node.reply_to(question), matrix.TEAM)
        assert_separate(node, member, stranger)


ONLY_MEMBERS = "Only the owner or a named member of this group can approve"


def test_a_named_members_task_in_a_matrix_room_works_in_the_rooms_folder(claim, tmp_path):
    team, member = people.MatrixRooms.TEAM, "@colleague:example.test"
    with (
        people.Forge(tmp_path) as forge,
        people.running(
            claim, tmp_path, settings=GROUPS.format("matrix"), web_env=forge.env
        ) as node,
    ):
        node.ragon("chat", "matrix", "group", "allow", team, "Team")
        node.ragon("chat", "matrix", "group", "members", "add", team, member)
        done = forge.give_to(node, "matrix", team) / "group-task"
        node.server.command = f"echo done >> {done.name}"  # in the folder that the task runs in
        matrix = people.start_matrix(node)
        task = node.question(RUN)
        matrix.tag(task, user=member)
        card, _ = matrix.wait_for("wants to run", team)
        matrix.react(card, "✅", room=team, user=matrix.STRANGER)
        matrix.wait_for(ONLY_MEMBERS, team)
        assert not done.exists(), "a stranger approved it"
        matrix.react(card, "✅", room=team, user=member)
        matrix.wait_for(node.reply_to(task), team)
        assert done.read_text() == "done\n"


def test_a_discord_channel_gets_no_folder_and_answers_its_named_member_apart(claim, tmp_path):
    """Discord's servers read the messages, so no code goes there: a member's task is a question."""
    channel, member = people.Discord.CHANNEL, "200000000000000009"
    with (
        people.running(claim, tmp_path, settings=GROUPS.format("discord")) as node,
        people.Discord(tmp_path / "tls") as discord,
    ):
        group = ("chat", "discord", "group")
        node.ragon(*group, "allow", channel, "Team")
        node.ragon(*group, "members", "add", channel, member)
        with pytest.raises(AssertionError, match="cannot have a folder"):
            node.ragon(*group, "folder", "set", channel, people.Forge.REPO)
        people.start_discord(node, discord)
        discord.join_server()
        named, stranger = node.question(), node.question("And of Spain?")
        discord.tag(named, user=member)
        discord.tag(stranger, user="200000000000000008")
        for question in (named, stranger):
            discord.wait_until_said(node.reply_to(question), channel)
        assert_separate(node, named, stranger)
        assert f"Member 1: {named}" in json.dumps(people.requests_with(node, named))
        assert "Member" not in json.dumps(people.requests_with(node, stranger)[0]["input"][-1])


def test_a_stranger_in_a_signal_group_gets_an_answer_without_tools(claim, tmp_path):
    settings = "[features]\nmessenger_groups = true\n"
    with (
        people.running(claim, tmp_path, settings=settings) as node,
        people.Signal(tmp_path / "signal") as signal,
    ):
        signal.start(node)
        signal.allow_group()
        owners, stranger = node.question(), node.question("And of Spain?")
        signal.say(owners)
        signal.wait_for(node.reply_to(owners))
        tagged = signal.tag("somebody-else", stranger)
        answer = signal.wait_for(node.reply_to(stranger))
        assert answer["groupId"] == signal.TEAM
        assert (answer["quoteAuthor"], answer["quoteTimestamp"]) == ("somebody-else", tagged)
        assert_separate(node, owners, stranger)
