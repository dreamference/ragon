"""The real SGLang server with a stand-in for the GPU scheduler: `standin_server.py EVENTS <launch_server args>`.

check.py runs it inside the image. Everything a request passes before and after the scheduler is
SGLang's own: the HTTP app, the handlers, the tokenizer manager, the detokenizer. The stand-in gives
each request it holds one token per STEP_S and ends one on an abort as Scheduler.abort_request does:
the ids that start with the abort's, at the next step. Every start, abort and end is a JSON line in
EVENTS.
"""

import array
import json
import sys
import time
from pathlib import Path
from typing import Any

STEP_S = 0.05
FIRST_TOKEN_S = 1.0
# Letters of the checkpoint's vocabulary, so that the answer has text.
LETTERS = range(64, 90)


class StandInScheduler:
    """Holds requests and answers them until their token limit or an abort."""

    def __init__(self, port_args: Any) -> None:
        """Connects to the tokenizer manager and the detokenizer as the scheduler does."""
        import zmq
        from sglang.srt.utils.network import get_zmq_socket

        context = zmq.Context(2)
        self.receive = get_zmq_socket(context, zmq.PULL, port_args.scheduler_input_ipc_name, False)
        self.send = get_zmq_socket(context, zmq.PUSH, port_args.detokenizer_ipc_name, False)
        self.running: dict[str, dict[str, Any]] = {}

    def note(self, event: str, **fields: Any) -> None:
        """Writes one line of EVENTS."""
        with Path(sys.argv[1]).open("a", encoding="utf-8") as file:
            file.write(json.dumps({"t": time.time(), "event": event, **fields}) + "\n")

    def take(self, got: Any) -> None:
        """Starts a request or marks the ones an abort names."""
        from sglang.srt.managers.io_struct import AbortReq, TokenizedGenerateReqInput

        if isinstance(got, TokenizedGenerateReqInput):
            limit = got.sampling_params.max_new_tokens
            self.running[got.rid] = {
                "tokens": 0,
                "limit": limit,
                "prompt": len(got.input_ids),
                "since": time.time(),
                "aborted": False,
            }
            self.note("start", rid=got.rid, limit=limit)
        elif isinstance(got, AbortReq):
            hit = [rid for rid in self.running if got.abort_all or rid.startswith(got.rid)]
            for rid in hit:
                self.running[rid]["aborted"] = True
            self.note("abort", rid=got.rid, matched=hit)

    def step(self, rid: str) -> None:
        """Gives one request its next token, and its end when it is due."""
        import msgspec
        from sglang.srt.managers.io_struct import BatchTokenIDOutput, sock_send

        state = self.running[rid]
        if not state["aborted"] and time.time() - state["since"] < FIRST_TOKEN_S:
            return
        state["tokens"] += 1
        reason = None
        if state["aborted"]:
            reason = {"type": "abort", "message": "Aborted"}
        elif state["tokens"] >= state["limit"]:
            reason = {"type": "length", "length": state["limit"]}
        token = array.array("q", [LETTERS[state["tokens"] % len(LETTERS)]])
        # The fields without a default differ between versions; those not named here may be None.
        fields = msgspec.structs.fields(BatchTokenIDOutput)
        values: dict[str, Any] = dict.fromkeys(field.name for field in fields if field.required)
        values.update(
            rids=[rid],
            finished_reasons=[reason],
            decoded_texts=[""],
            decode_ids=[token],
            read_offsets=[0],
            output_ids=[token],
            skip_special_tokens=[True],
            spaces_between_special_tokens=[True],
            no_stop_trim=[False],
            prompt_tokens=[state["prompt"]],
            reasoning_tokens=[0],
            completion_tokens=[state["tokens"]],
            cached_tokens=[0],
            retraction_counts=[0],
        )
        sock_send(self.send, BatchTokenIDOutput(**values))
        if reason:
            del self.running[rid]
            self.note("end", rid=rid, reason=reason["type"], tokens=state["tokens"])

    def run(self) -> None:
        """Steps until the server ends the process."""
        import zmq
        from sglang.srt.managers.io_struct import sock_recv

        while True:
            time.sleep(STEP_S)
            while self.receive.poll(0):
                self.take(sock_recv(self.receive, zmq.NOBLOCK))
            for rid in list(self.running):
                self.step(rid)


def run_standin_scheduler(_server_args: Any, port_args: Any, *ranks_and_pipe: Any) -> None:
    """Takes run_scheduler_process's place; the pipe's position differs between versions."""
    scheduler = StandInScheduler(port_args)
    pipe = next(one for one in ranks_and_pipe if hasattr(one, "send"))
    pipe.send(
        {
            "status": "ready",
            "max_total_num_tokens": 100_000,
            "max_req_input_len": 90_000,
            "startup_time": {},
        }
    )
    scheduler.run()


if __name__ == "__main__":
    from sglang.srt.entrypoints.http_server import launch_server
    from sglang.srt.server_args import prepare_server_args

    launch_server(
        prepare_server_args(sys.argv[2:]), run_scheduler_process_func=run_standin_scheduler
    )
