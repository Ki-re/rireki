# Prepare the master

**None stored:** ask the user for the LaTeX file of their CV. Never compose one from the ad, a
profile page or memory. If their CV is not LaTeX, say that this skill cannot fill it in, and stop.

**No markers:** propose them once, as comments only:

```latex
%<block harbor>
\job{Harbor Example Ltd}{2021--2024}
\begin{itemize}
\item
%<slot harbor.booking>
Helped move the booking system to PostgreSQL.
%</slot>
\end{itemize}
%</block>
```

- Each marker has its own line. Names use `a-z 0-9 . _ -` and are unique. Blocks do not nest in
  blocks, nor slots in slots; a slot holds no block.
- A slot holds running text only. Keep employers, titles, dates, degrees, contact details, links,
  file names, options and commands outside, so that no draft can change them.
- A block is what can be left out whole, including its `\item` or list. Blocks can swap places
  only if nothing but blank lines is between them.
- Prefer one block for each bullet, with the job's heading outside, over one for the whole job: then
  bullets can be reordered and no job disappears. At least one bullet of a list must stay, or LaTeX
  fails.
- Change nothing but markers and the line breaks they need. Build both versions and compare the
  pages to prove it.

Show the diff and ask for approval. Then store the full marked source. Never retype it, also not when it
had its markers already: let the command line read the file, with the other fields on stdin:

`rireki document_add --json - --field-file source=<file> --actor <you> --idempotency-key <key>`

The `document.sha256` of the answer has to be the SHA-256 of the file. Do not send a
master over MCP: a version never changes, and a typing error would stay in it. Without the command
line, leave the file for a session that has it. `document_add` takes it with `kind: cv`,
`format: latex`, a `name` that tells the language such as `english`, no `job_id`, `confirmed_by`
(the user) and `quote` (their own words, not your summary). If they decline, do not ask again: the
unmarked CV can be sent as it is, but not tailored.
