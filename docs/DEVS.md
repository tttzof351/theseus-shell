# Testing Theseus in macOS Terminal.app

Run this check after changing terminal colors or shell shutdown. It opens
a real Terminal.app window and requires a logged-in macOS desktop. The
standard Cargo, Docker and CI runs skip it.

## Run the test

From the repository root, run

```sh
cargo test --locked --test terminal_app -- --ignored --nocapture
```

If macOS asks for permission to control Terminal, allow Automation access
for the app running the test. Leave the new window untouched until it closes.

The [Rust test](../tests/terminal_app.rs) creates a temporary home, project
and config. The [AppleScript](../tests/fixtures/terminal_app.applescript)
starts Theseus, checks that the title is `project` at the prompt, sends
`/exit` and checks that Theseus clears its title and returns to zsh with
exit status zero.

## Read the result

Expect `1 passed`. The test prints three sets of RGB values reported by
Terminal.app. Each color must change from `Before` to `During` and return
to its exact `Before` value in `After`.

| Failure | What to check |
| --- | --- |
| Automation denied | Check the launching app under System Settings → Privacy & Security → Automation. |
| Timeout waiting for `tester project>` | Theseus did not reach the expected prompt in time. Check startup and shell initialization. |
| Timeout waiting for `TEST-RETURNED-0` | Check for a stalled shutdown or a nonzero exit status. |
| `No change for OSC` | Check whether the theme applied and whether the original profile already used the test color. |
| `Not restored for OSC` | Compare `Before` and `After`. OSC 10 controls text, 11 the background and 12 the cursor. |

See the [development guide](DEV.md#required-checks) for the PTY and xterm.js checks.
