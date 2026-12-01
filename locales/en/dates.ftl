# $n: ISO weekday number, 1 = Monday … 7 = Sunday
weekday = { $n ->
    [1] Monday
    [2] Tuesday
    [3] Wednesday
    [4] Thursday
    [5] Friday
    [6] Saturday
   *[7] Sunday
}
weekday-short = { $n ->
    [1] Mon
    [2] Tue
    [3] Wed
    [4] Thu
    [5] Fri
    [6] Sat
   *[7] Sun
}
# $n: month number, 1 = January … 12 = December
month = { $n ->
    [1] January
    [2] February
    [3] March
    [4] April
    [5] May
    [6] June
    [7] July
    [8] August
    [9] September
    [10] October
    [11] November
   *[12] December
}
month-short = { $n ->
    [1] Jan
    [2] Feb
    [3] Mar
    [4] Apr
    [5] May
    [6] Jun
    [7] Jul
    [8] Aug
    [9] Sep
    [10] Oct
    [11] Nov
   *[12] Dec
}
# Saturday 5 December 2026
date-long = { $weekday } { $day } { $month } { $year }
# Sat 5 Dec
date-short = { $weekday } { $day } { $month }
# Sat 9 Jan 2027
date-short-year = { $weekday } { $day } { $month } { $year }
