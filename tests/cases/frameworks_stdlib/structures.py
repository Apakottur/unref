import ctypes


# ctypes reads these attributes of a structure or union when it makes the class.
class Point(ctypes.Structure):
    _fields_ = [("x", ctypes.c_int), ("y", ctypes.c_int)]
    _pack_ = 1
    _align_ = 4
    _other_ = 2  # expect: 5 [unused-attribute]


class Value(ctypes.Union):
    _anonymous_ = ("point",)
    _fields_ = [("point", Point), ("number", ctypes.c_long)]


class Header(ctypes.BigEndianStructure):
    _layout_ = "ms"
    _fields_ = [("size", ctypes.c_uint32)]


# Not a structure: the attributes are reported.
class Plain:
    _fields_ = []  # expect: 5 [unused-attribute]


Point, Value, Header, Plain
