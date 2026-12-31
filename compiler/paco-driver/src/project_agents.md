# Working on this project

This project is written in Paco. Before you write or change any Paco, run
`paco guide`, and then `paco guide <topic>` for the topics your change touches.
It describes the installed compiler. Don't rely on what you know from Go or Rust.

After every edit:

```
paco check --json main.paco
paco test
paco fmt --write <file>
```

`paco explain <code>` tells what a diagnostic means, its cause and its fix.

`paco run` runs the program, and `paco build --release` builds the one to ship.
