ENTRY { title } { } { }
FUNCTION {misc} { }
FUNCTION {show}
{ duplicate$ #3 text.prefix$ write$ newline$
  duplicate$ text.length$ int.to.str$ write$ newline$
  duplicate$ purify$ write$ newline$
  width$ int.to.str$ write$ newline$
}
FUNCTION {fill}
{ "{\v O}rd{\'e}s" show
  "{\relax ab}cd" show
  "a{\v{c}}{\o}k" show
  "{ab}{\'e}cdef" show
  "{\'{e}" show
  "{\'E}." show
  "{\ae}{\OE} {\ss}x" show
  "-}-9-Jr{\AE}," show
  "{\ss}}a{\relax x}{\v{c}}" show
}
READ
EXECUTE {fill}
