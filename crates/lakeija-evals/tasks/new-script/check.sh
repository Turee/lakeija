[ -x bin/slugify ] || { echo "bin/slugify is missing or not executable"; exit 1; }
in='Hello, World!
  Already-slugged  
Mixed_CASE: 100% ok
---
Tabs	and   spaces

A'
want='hello-world
already-slugged
mixed-case-100-ok

tabs-and-spaces

a'
got=$(printf '%s\n' "$in" | bin/slugify)
[ "$got" = "$want" ] || { echo "unexpected output:"; echo "$got"; exit 1; }
[ "$(printf 'Foo  Bar' | bin/slugify)" = "foo-bar" ] || { echo "a last line without a newline fails"; exit 1; }
[ -z "$(printf '' | bin/slugify)" ] || { echo "empty input must give no output"; exit 1; }
