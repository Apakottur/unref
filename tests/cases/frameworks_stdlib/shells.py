import cmd


# `cmd.Cmd` calls the method named `do_`, `complete_` or `help_` and the command.
class Shell(cmd.Cmd):
    def do_greet(self, arg):
        return None

    def complete_greet(self, text, line, begidx, endidx):
        return []

    def help_greet(self):
        return None

    def default(self, line):
        return None

    def run_greet(self):  # expect: 9 [unused-method]
        return None


# Not a shell: a method named like a command is reported.
class Plain:
    def do_greet(self, arg):  # expect: 9 [unused-method]
        return None


Shell, Plain
