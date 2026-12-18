# Independent first-use trials

Use this worksheet for the [beta evaluation](roadmap.md). It contains no
trial results. A site smoke test or a CI job cannot count as a participant.

Recruit five developers new to the repository across macOS, Linux and
Windows. Give each person the same published website URL and no command
hints. Record the published SDK, VSIX and site revision before starting.
Evaluate the public build shown on that site. Keep separate notes for
development builds.

## First run

Start a timer when the participant opens the site. Stop at the first
successful `Hello, CSharpX!`. Record download time and time spent
installing native dependencies separately. Keep the full elapsed time,
including false starts. Record assistance and abandoned attempts.

| Trial | OS / CPU | Native tools ready at start | Correct SDK selected unaided | Download (s) | Setup (s) | Greeting (s) | First error | Help required |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| A | | | | | | | | |
| B | | | | | | | | |
| C | | | | | | | | |
| D | | | | | | | | |
| E | | | | | | | | |

Use anonymous labels and redact file paths, identifiers and credentials
from any diagnostics. Leave missing times empty. The target is at least
four independent successes out of five. For participants with native
tools already installed, report the median time to a successful greeting,
the sample size and every failure. The time target is at most 300 seconds.
If there are no successes in that group, report the time as unmeasured.

## Follow-up tasks

Record success, time, first issue and any help for each task separately.

1. Find the compiled binary, run it outside the project and explain the
   build tools and system libraries it needs.
2. Introduce a type error in the editor, locate it, fix it, rebuild and
   run a test.
3. Identify an unsupported C# construct and a .NET library that cannot
   be used directly. Explain the network exposure of the HTTP example.
4. Trace one benchmark to its source, host, compiler options and raw
   samples. Repeat it and verify that the workload gives the right result.

Review each failure with the specific host and version. Repeat changed
steps with new participants. Keep the observations for each revision
separate. Five trials can uncover friction but cannot establish
production readiness.
