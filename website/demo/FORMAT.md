# Demo recording format

The recording is text: one JSON file, `session.json`, holding timed frames.

```json
{"format": 1, "placeholder": true, "frames": [{"t": 0, "text": "$ ragon\n"}]}
```

- `format`: the number 1.
- `placeholder`: `true` while the frames are invented; the real capture of a node session sets it to `false`.
- `frames`: a non-empty list in time order. Each frame has `t`, the milliseconds since the start (a number, not below the previous frame's), and `text`, the characters the terminal prints at that moment (a string; no binary, no images).

**Status: `session.json` is a placeholder.** Its frames are made up to fix the shape; the real capture replaces it.

`tests/test_website.py` (`-k recording_format`) rejects frames out of time order or with non-text content.
