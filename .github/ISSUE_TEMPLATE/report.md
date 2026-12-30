---
name: Bug or improvement
about: tooweak got something wrong, or should work differently
---
<!--
Rules for people and AI agents. Delete every comment before posting.

1. One problem per issue, in English, at most 300 words including code and output: wc -w body.md
2. Search first, closed issues too:
   gh issue list -R golyshevskii/tooweak --state all --search "<rule or message>"
3. Reproduce it on the latest release in a new project with made-up names, and paste what
   that run printed. Never include names, paths, code, output or links of a private project.
   If it does not reproduce there, say so in the first line and describe it in words.
4. A bug is a crash, a hang, or a result that contradicts README.md or docs/cli-contract.md:
   quote the sentence it contradicts. Anything else is an improvement.
5. Write what you ran and what you saw. Do not guess the cause.
6. An AI agent shows its user the exact title and body, and posts only after they approve:
   gh issue create -R golyshevskii/tooweak --title "<the symptom in one line>" --body-file body.md
-->
**Kind:** bug | improvement

### What happens
<!-- One or two sentences: what tooweak printed or did. -->

### Example
<!-- Files, settings, command, output. For a wrong verdict: in how many of 3 runs you got it, and what
pytest says with the mutation applied by hand. For a crash: the last lines of stderr. -->

### Expected
<!-- What it should print or do, and why. For an improvement, also what it helps with. -->

### Version
<!-- tooweak, Python, pytest and its plugins that change how tests run, OS. -->
