---
name: skill-creator
description: Create or improve an Agent Skills SKILL.md for a repeatable workflow.
---

# Create a skill

Identify the workflow, its triggers, required inputs, and the smallest useful set of steps. Ask for missing information only when necessary. Use the existing project conventions and avoid placing credentials or private data in a skill.

Create `.agents/skills/<name>/SKILL.md` unless the user requests another location. Use a short lowercase hyphenated directory and matching `name`. Include YAML frontmatter with `name` and a specific `description` explaining when to use the skill. Follow it with concise Markdown instructions, referencing supporting files only when needed.

Review the resulting instructions for clarity, test any commands in an appropriate safe environment, and explain how to use the skill. A skill cannot grant permissions or override the user's instructions.
