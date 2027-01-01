# Agent Skills

A skill is a Markdown file with instructions for a recurring task. To try one,
create `.agents/skills/rust-review/SKILL.md` in your working directory.

```markdown
---
name: rust-review
description: Review Rust changes for error handling and missing tests.
---

Check each changed error path. For every finding, give the file and line
and suggest a test that would reproduce the problem.
```

To share the skill across projects in the same [workspace](CONFIG.md#workspaces),
use `~/.theseus/skills/rust-review/SKILL.md` for `default` or
`~/.theseus/workspaces/work/skills/rust-review/SKILL.md` for `work`.
The name must match the directory name. Use lowercase letters
and digits separated by single hyphens, up to 64 characters. The description
must be a nonempty string of up to 1,024 characters.

## Using a skill

At startup and after a working directory change, the interactive shell checks
for skills before displaying the next prompt. It shows the available names
if the catalog is nonempty and has changed. Moving through directories adds
nothing to the conversation.

Ask the agent to review your changes, or run `theseus -p 'Review my Rust changes'`.
Theseus silently includes the current catalog of names, descriptions and
absolute paths in the model request.
The model can use the existing `read_file` tool to read relevant instructions.
If no skills are found, Theseus skips the skill catalog and stays silent.
The [working directory reminder](CONFIG.md#shell-context) still accompanies each prompt.

To include the full instructions yourself, type `/skills`, search by name or
description and press **Enter**. **Esc** or **Ctrl+C** cancels. The picker
works locally, even with `read_file` disabled. You can activate several skills
before asking a question. Selecting an unchanged active skill again does nothing.

| Terminal notice | Meaning |
| --- | --- |
| `◆ Skills available: rust-review` | Theseus found this skill locally. |
| `◆ Skill read: rust-review` | The agent read part or all of the file. Shown once per skill per request. |
| `◆ Skill activated: rust-review` | You added the full instructions through `/skills`. |

With `-p`, discovery happens at request time and notices go to stderr.
Only manual selections get the `[active]` label.

The catalog and manual selections apply to the working directory of each
request. Theseus reuses a nonempty catalog there. Open `/skills` to refresh it
after editing files and select an edited skill again to activate the new version.
After `/resume` or `/compact`, Theseus checks saved selections against the files
before using them. Earlier chat messages and tool results can still contain
excerpts. Use `/reset` to clear the conversation and reload the configuration.
Existing sessions still work. Older versions of Theseus may be unable to
resume sessions that contain skill reminders.

## Configuration

These defaults apply even if your [config file](CONFIG.md#choose-a-config-file)
has no `skills` section.

```json
{
  "skills": {
    "enabled": true,
    "project_dirs": [".agents/skills"],
    "global_dirs": ["$WORKSPACE/skills"],
    "search_parents": false,
    "max_depth": 1
  }
}
```

- Theseus checks project paths relative to the working directory first, then
  global paths (absolute or starting with `~/` or `$WORKSPACE/`). The first valid skill with a
  given name wins. Use `[]` to skip either group. Paths cannot contain `..`.
- With `search_parents` enabled, project lookup continues up to the nearest
  Git root, inclusive. Outside Git it stays in the working directory.
- `max_depth` accepts 1–8. Depth 1 finds `<root>/<name>/SKILL.md`, depth 2
  also finds `<root>/<group>/<name>/SKILL.md`. Discovery skips symlinks.

**Untrusted repositories and CI.** Project descriptions can influence the model.
Set `"project_dirs": []` to use only your global skills, or `"enabled": false`
to disable discovery, activation, skill notices and sending saved skill reminders. These
settings leave ordinary tools such as `bash` and `read_file` unchanged. Loading
a skill never runs scripts or grants tools through `tools` or `allowed-tools`.
Theseus saves reminders, including manually added instructions, with the
conversation in the workspace’s `logs/` directory. Keep secrets out of skills.

Discovery checks up to 4,096 directory entries and accepts YAML headers up to
16 KiB. The model catalog fits 32 KiB. Use `/skills` to see other valid entries
and diagnostics. Manual instructions including markup are limited to 64 KiB
per skill and 128 KiB per working directory.
