# An import in a class body binds an attribute of the class, which is read as `self.Sidebar`, so
# it counts as a use.
class Shell:
    from import_in_class_body_helpers import Sidebar

    def run(self):
        return self.Sidebar()


Shell().run()
