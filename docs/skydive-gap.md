# Freefall and Skydive, side by side

What to measure against, and what to do next. Skydive figures come from
launch coverage of December 2026 (linked below), mostly OpenAI's own numbers;
Freefall figures come from this repository. "Not measured" means just that.

| | Skydive | Freefall on Windows | Next |
|---|---|---|---|
| Task success | No public figure; reviews say about the same accuracy as before | 87% on ten fixture tasks with Haiku 5.5 or GPT-6 Luna ([BENCHMARKS](../BENCHMARKS.md)); other models not measured | Each request counts in Settings, Tokens: done right, time and tokens per model |
| Time per task | About 2 min on OSWorld 2.1 | Median 3.4 s on those (much shorter) fixtures; OSWorld not measured | The panel times every request |
| Use | Minutes of the plan: about 5 h a week on the $100 plan; the meter runs while it listens | Tokens of the model you choose; nothing while idle | Fewer calls per task |
| Where it works | macOS 26, Apple silicon, one task you watch | Windows, macOS, Linux; also in the background while you use the PC, moving to the app the task needs | |
| Voice | Continuous, interrupts at any moment | Push to talk and hands-free; Live mode is in the code but off in the Windows app | Live, in a later version |
| Teaching | Arrows, circles and notes over the app | The same, in Guide mode | |
| Questions | Before sending and deleting, a few seconds to stop it | The same: a send counts down 3 seconds and goes. Paying, deleting for good and passwords wait for a yes | |
| Everyday cases | No public figure | Email, video, booking, calendar, files, a setting pointed at, a message: seven scripted cases in the real app, on local pages ([tests/windows_cases](../tests/windows_cases/run.py)); real sites and models not measured | The first real tasks |
| Several screens | Sees all of them | Sees the one in use, and can look at another when the task needs it | |
| Memory | Instructions you write | Learned skills, preferences and "always allow" | |
| Phone | No | The panel, on the home Wi-Fi | |
| Real-time games | Fails too, in reviews | No | Out of reach |

## A task's cost

Real tasks spent about 5,000 tokens a call, and most calls did no work: of 46
zooms, 27 were of most of the screen, which every call shows anyway. What
changed:

- a web address opens directly in the browser a background task works in;
- the next look waits for that page to load;
- a zoom of most of the screen sends no second picture;
- the drawing instructions go only with tasks that may draw;
- the second look after `done` is skipped for one-part tasks that only opened
  or pressed something.

Opening a page took 2 calls in a scripted run. The text of each call is 11%
shorter over 3,482 recorded turns. What a real model saves is not measured.

## Sources

[DataCamp](https://www.datacamp.com/blog/openai-skydive),
[ToolHow](https://toolhow.org/blog/openai-skydive-review/),
[Damex](https://damex.digital/blog/openai-skydive-review/),
[Paulo de Araujo](https://paulodearaujo.com/blog/skydive-review/).
