STRINGS { g1 g2 g3 g4 g5 g6 g7 g8 g9 g10 g11 g12 }
ENTRY { title } { } { }
FUNCTION {misc} { }

FUNCTION {fill}
{ "one" 'g1 := "two" 'g2 := "three" 'g3 := "four" 'g4 := "five" 'g5 :=
  "six" 'g6 := "seven" 'g7 := "eight" 'g8 := "nine" 'g9 := "ten" 'g10 :=
  "eleven" 'g11 := "twelve" 'g12 :=
  g1 write$ newline$ g10 write$ newline$ g11 write$ newline$ g12 write$ newline$
}
READ
EXECUTE {fill}
