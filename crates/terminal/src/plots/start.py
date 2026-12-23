# Overglyph 的控制台启动时运行：没有另外选后端时，把 matplotlib 的图存成 PNG，交给 Overglyph 显示。
# 文件名是“第几张-第几次更新.png”；写完才改成这个名字，所以看到了就是完整的。


def _overglyph():
    import os
    import sys
    import weakref

    folder = os.environ.pop("OVERGLYPH_PLOTS", None)
    # 在这里启动的别的程序用不着这个文件
    own = os.environ.pop("OVERGLYPH_PYTHONSTARTUP", None)
    if own:
        os.environ["PYTHONSTARTUP"] = own
    else:
        os.environ.pop("PYTHONSTARTUP", None)
    if not folder:
        return own

    NAME = "overglyph_plots"
    known = []  # [图, 第几张, 第几次]
    count = 0

    def save():
        """存好新画的和改过的图。"""
        nonlocal count
        pyplot = sys.modules.get("matplotlib.pyplot")
        module = sys.modules.get(NAME)
        if pyplot is None or module is None:
            return
        from matplotlib._pylab_helpers import Gcf

        known[:] = [entry for entry in known if entry[0]() is not None]
        for manager in Gcf.get_all_fig_managers():
            figure = manager.canvas.figure
            ours = isinstance(manager.canvas, module.FigureCanvas)
            if ours and all(entry[0]() is not figure for entry in known):
                known.append([weakref.ref(figure), 0, 0])
        for entry in known:
            figure = entry[0]()
            empty = not (figure.axes or figure.texts or figure.images or figure.lines or figure.patches)
            if empty or not (figure.stale or entry[2] == 0):
                continue
            if entry[1] == 0:
                count += 1
                entry[1] = count
            entry[2] += 1
            path = os.path.join(folder, "%06d-%06d" % (entry[1], entry[2]))
            try:
                figure.savefig(path + ".tmp", format="png", dpi=200, bbox_inches="tight")
                os.replace(path + ".tmp", path + ".png")
            except Exception as error:
                print("%s: %s" % (type(error).__name__, error), file=sys.stderr)
            figure.stale = False

    def close():
        pyplot = sys.modules.get("matplotlib.pyplot")
        if pyplot is not None and NAME in sys.modules:
            pyplot.close("all")

    def backend():
        import types

        from matplotlib.backend_bases import FigureManagerBase
        from matplotlib.backends.backend_agg import FigureCanvasAgg

        class FigureCanvas(FigureCanvasAgg):
            pass

        def show(*args, **kwargs):
            save()
            close()

        def new_figure_manager_given_figure(num, figure):
            return FigureManagerBase(FigureCanvas(figure), num)

        def new_figure_manager(num, *args, FigureClass=None, **kwargs):
            if FigureClass is None:
                from matplotlib.figure import Figure as FigureClass
            return new_figure_manager_given_figure(num, FigureClass(*args, **kwargs))

        module = types.ModuleType(NAME)
        module.FigureCanvas = FigureCanvas
        module.FigureManager = FigureManagerBase
        module.new_figure_manager = new_figure_manager
        module.new_figure_manager_given_figure = new_figure_manager_given_figure
        module.show = show
        sys.modules[NAME] = module

    class Finder:
        """第一次用 pyplot 以前换后端；用户自己选过的不动。"""

        @staticmethod
        def find_spec(name, path=None, target=None):
            if name == "matplotlib.pyplot":
                sys.meta_path.remove(Finder)
                try:
                    import matplotlib

                    chosen = dict.__getitem__(matplotlib.rcParams, "backend")
                    if not isinstance(chosen, str) and not os.environ.get("MPLBACKEND"):
                        backend()
                        matplotlib.rcParams["backend"] = "module://" + NAME
                except Exception as error:
                    print("%s: %s" % (type(error).__name__, error), file=sys.stderr)
            return None

    sys.meta_path.insert(0, Finder)

    try:
        ip = get_ipython()
    except NameError:
        # 没有 IPython：每次显示提示符以前看一看
        class Prompt(str):
            def __str__(self):
                save()
                return ">>> "

        sys.ps1 = Prompt(">>> ")
        return own

    last = None

    def before(info):
        # 运行一整段代码，或者把同一句再运行一次，都从新的图开始；一句一句运行时，接着往同一张图上画
        nonlocal last
        import ast

        code = info.raw_cell or ""
        try:
            several = len(ast.parse(ip.transform_cell(code)).body) > 1
        except SyntaxError:
            several = False
        if several or code == last:
            close()
        last = code

    ip.events.register("pre_run_cell", before)
    ip.events.register("post_run_cell", lambda result: save())
    return own


_overglyph = _overglyph()
if _overglyph:
    with open(_overglyph, encoding="utf-8") as _overglyph:
        exec(compile(_overglyph.read(), _overglyph.name, "exec"))
del _overglyph
