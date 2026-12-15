# Taskbook

Taskbook is a single-user task manager written in CSharpX. It supports a terminal session and individual commands. All commands work offline except `post`.

## Start a session

Run `csxx run examples/Taskbook` from the repository or SDK root. At the prompt, enter one command per line.

```text
add Write the guide
add Review the release
done 1
list
stats
quit
```

In a new file, the summary is `1 open, 1 done, 0 archived`. Run the program again in the same directory to see the remaining open task. Use `list` to include completed tasks.

## Use the executable directly

Build once with `csxx build examples/Taskbook --release`. On macOS and Linux, run the following from the same working directory. On Windows, the executable is `examples\Taskbook\bin\Release\taskbook.exe`.

```sh
app=./examples/Taskbook/bin/Release/taskbook
"$app" list open
"$app" rename 2 "Review the CLI release"
"$app" find CLI
"$app" reopen 1
"$app" archive 2
"$app" list archived
"$app" restore 2
"$app" export
```

Search is case-sensitive. `export` writes a Markdown checklist to standard output. Archived tasks keep their IDs and completion state. Commands return 0 on success, 2 for invalid input and 1 for a file or HTTP failure. In interactive mode, a rejected command leaves the session open.

## Choose a file

By default, Taskbook writes `tasks.taskbook` in the current working directory. Pass `--file PATH` before a command or before entering the shell to select another file.

```sh
"$app" --file work.taskbook add "Check the build"
"$app" --file work.taskbook stats
```

The file contains the complete UTF-8 edit history, including old titles. Each accepted edit appends one tab-separated record. Taskbook validates the history before appending and rejects incomplete records. Titles must be single-line text without tabs. Keep one writer per file. The preview reads the entire journal for each command and has no file locking or compaction.

## Send counts to a webhook

The optional `post URL` command sends a UTF-8 JSON document to an HTTP or HTTPS endpoint you choose. The first session above produces the following payload.

```json
{"open":1,"done":1,"archived":0}
```

No titles, paths or edit history are included. A successful response prints the HTTP status. A failed request leaves the journal unchanged. There is no automatic upload or background sync.

## Test

```sh
csxx test examples/Taskbook
```

[Book.csxx](Book.csxx) holds task state, [Journal.csxx](Journal.csxx) validates and appends records, [Commands.csxx](Commands.csxx) implements the commands and [Program.csxx](Program.csxx) handles arguments and interactive input.
