# Theseus-shell

![Theseus Logo](assets/theseus-logo-l5.png)

**Theseus-shell** is a Rust shell wrapper with an embedded LLM agent.

It runs regular shell commands through a PTY, keeps command input/output history,
and can switch from shell mode into agent-assisted workflows.

If you are wondering why another agent should exist, the short motivation
is described in [docs/MOTIVATION.md](docs/MOTIVATION.md).

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/tttzof351/theseus-shell/master/install.sh | bash
```
