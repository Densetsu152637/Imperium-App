# Summarize only numeric durations. Never copy logs, paths or arbitrary test output.
{
  gsub(/\033\[[0-9;]*m/, "")
  sub(/\r$/, "")
}
/^ *Finished `test` profile .* target\(s\) in / {
  sub(/^.* target\(s\) in /, "")
  if (length <= 24 && /^([0-9]+m )?[0-9]+(\.[0-9]+)?s$/ && ++builds <= 8)
    print "- Cargo test build " builds " took " $0
}
/^ *Summary \[ *[0-9]+(\.[0-9]+)?s\] [0-9]+ tests? run/ {
  sub(/^ *Summary \[ */, "")
  sub(/\].*$/, "")
  if (length <= 24 && ++reported == 1)
    print "- Nextest execution took " $0
}
