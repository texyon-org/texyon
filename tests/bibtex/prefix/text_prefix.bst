ENTRY { title } { } { }
FUNCTION {misc} { }
FUNCTION {show} { #3 text.prefix$ write$ newline$ }
FUNCTION {fill}
{ "{\v O}rd{\'e}s" show
  "{\relax ab}cd" show
  "a{\v{c}}{\o}k" show
  "{ab}{\'e}cdef" show
  "{\'{e}" show
}
READ
EXECUTE {fill}
