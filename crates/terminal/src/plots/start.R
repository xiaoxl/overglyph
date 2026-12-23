# Run when an Overglyph console starts: runs the profile R would have run,
# then, unless that chose a graphics device, saves plots as PNG for Overglyph.
# Files are named <plot>-<revision>.png and renamed into place when complete.
local({
  folder <- Sys.getenv("OVERGLYPH_PLOTS")
  own <- Sys.getenv("OVERGLYPH_R_PROFILE")
  if (nzchar(own)) Sys.setenv(R_PROFILE_USER = own) else Sys.unsetenv("R_PROFILE_USER")
  Sys.unsetenv(c("OVERGLYPH_PLOTS", "OVERGLYPH_R_PROFILE"))

  loadNamespace("grDevices")
  default <- getOption("device")
  if (!nzchar(own)) own <- if (file.exists(".Rprofile")) ".Rprofile" else "~/.Rprofile"
  if (file.exists(own)) try(source(own, local = globalenv()))
  if (!nzchar(folder) || !interactive() || !identical(default, getOption("device"))) return(invisible())

  mine <- 0L        # our device
  page <- 0L        # which plot is on it
  revision <- 0L
  drawn <- FALSE    # the page has more than settings such as par()
  last <- NULL

  open <- function(file, ...) grDevices::png(file, width = 7, height = 5, units = "in", res = 200, ...)
  ours <- function() mine > 1L && mine %in% grDevices::dev.list()

  save <- function() {
    if (!drawn || !ours()) return(invisible())
    current <- grDevices::dev.cur()
    grDevices::dev.set(mine)
    on.exit(if (current > 1L) grDevices::dev.set(current))
    plot <- grDevices::recordPlot()
    if (identical(plot[[1L]], last)) return(invisible())
    last <<- plot[[1L]]
    revision <<- revision + 1L
    path <- file.path(folder, sprintf("%06d-%06d", page, revision))
    open(paste0(path, ".tmp"))
    copy <- grDevices::dev.cur()
    tryCatch(grDevices::replayPlot(plot), finally = grDevices::dev.off(copy))
    file.rename(paste0(path, ".tmp"), paste0(path, ".png"))
    invisible()
  }
  safely <- function() tryCatch(save(), error = function(e) message(conditionMessage(e)))

  turn <- function() {
    page <<- page + 1L
    revision <<- 0L
    drawn <<- FALSE
    last <<- NULL
  }
  busy <- FALSE     # replaying also runs the hooks
  new_page <- function(fresh) {
    if (busy || !ours() || grDevices::dev.cur() != mine) return(invisible())
    if (drawn && fresh()) {
      busy <<- TRUE
      on.exit(busy <<- FALSE)
      safely()
      turn()
    }
  }
  # the device may be opened only between the two hooks
  started <- function(...) if (!busy && ours() && grDevices::dev.cur() == mine) drawn <<- TRUE

  options(device = function(...) {
    turn()
    # only records; nobody sees it, and without antialiasing it is several times
    # faster while text keeps exactly the size it has when saved
    open(tempfile("overglyph", fileext = ".png"), antialias = "none")
    grDevices::dev.control(displaylist = "enable")
    mine <<- grDevices::dev.cur()
  })
  setHook("before.plot.new", function(...) new_page(function() graphics::par("page")))
  setHook("before.grid.newpage", function(...) new_page(function() TRUE))
  setHook("plot.new", started)
  setHook("grid.newpage", started)
  addTaskCallback(function(...) {
    busy <<- TRUE
    on.exit(busy <<- FALSE)
    safely()
    TRUE
  }, name = "overglyph")
  invisible()
})
