# Back office: instructions of a recipe version, as text or steps (F14, ADR 0049)
method-title = Method
method-none-hint = Optional. Write the method as plain text, or as steps with time and temperature.
method-to-text = As text
method-to-steps = As steps
method-remove = Remove method
method-to-text-text = The steps will be removed. You start with empty text.
method-to-steps-text = The text will be removed. You start with an empty list of steps.
method-remove-text = The method of this version will be removed.
method-switch-confirm = Yes, convert
method-remove-confirm = Yes, remove
method-text-label = Text
method-text-hint = Plain text. A blank line starts a new paragraph.
method-steps-empty = No steps yet. Add your first step below.
method-step-new = New step
method-step-add = Add step
method-step-name = Name
method-step-duration-label = Duration
method-step-temperature-label = Temperature
# $name: Bulk
method-step-up = Move { $name } up
method-step-down = Move { $name } down
method-step-remove = Remove { $name }
method-error-step-name = Give the step a name of 80 characters at most.
method-error-duration = Enter a duration from 1 to 10080 minutes, or leave it empty.
method-error-temperature = Enter a temperature from -30 to 300 °C, or leave it empty.
method-error-notes = The notes are too long: 1000 characters at most.
method-error-step = This step isn’t right. Check the fields.
method-error-steps = A version has 40 steps at most.
method-error-text = The text is too long: 10,000 characters at most.
method-error-stale = The method changed in the meantime. Check whether your change still needs adding.
method-error-gone = This step no longer exists.
method-start = Start time
# $date: Friday 4 December
method-start-hint = On { $date }. Just for calculating, nothing is saved.
method-start-error = Enter a time, such as 09:00.
method-show = Calculate times
method-end = Done
method-untimed = { $n ->
    [one] 1 step has no duration and isn’t counted.
   *[other] { $n } steps have no duration and aren’t counted.
}
method-days-later = { $n ->
    [one] +1 day
   *[other] +{ $n } days
}
# $min: 30
method-duration-minutes = { $min } min
# $hours: 4
method-duration-hours = { $hours } h
method-duration-hours-minutes = { $hours } h { $min } min
# $c: 24
method-temperature = { $c } °C
method-error-kind = Choose text, steps or no method.
# $text: the text that was not saved
method-error-stale-text = The method changed in the meantime. Your text wasn’t saved: { $text }
method-edit-hint = Tap a field to change it. Enter or Tab saves, Esc undoes.
method-steps-caption = Steps
method-col-time = Time
method-col-duration = Min
method-col-temperature = °C
# $n: 1
method-cell-name = Name of step { $n }
method-cell-duration = Duration of step { $n } in minutes
method-cell-temperature = Temperature of step { $n } in °C
method-cell-notes = Notes for step { $n }
method-notes-add = + Note
method-add-hint = You fill in temperature and notes afterwards in the table.
