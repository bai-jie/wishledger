import unittest

from test_twice import MOST, main

OK = "test result: ok. {} passed; 0 failed; 0 ignored\n"


def bad(*names, programs=1, listed=1):
    lines = "".join(f"test {n} ... FAILED\n" for n in names)
    return 101, lines + "test result: FAILED. 9 passed; 1 failed\n" * programs + f"error: {listed} target{'s'[:listed > 1]} failed:\n"


class TestTwice(unittest.TestCase):
    def tries(self, *results):
        """依次给出这些结果，返回结束状态和各跑了什么。"""
        left, ran = list(results), []

        def run(command):
            ran.append(command)
            return left.pop(0)

        code = main(run)
        self.assertEqual(left, [])
        return code, ran

    def test_passing_runs_once(self):
        self.assertEqual(self.tries((0, OK.format(3)))[0], 0)

    def test_only_the_failed_ones_run_again(self):
        code, ran = self.tries(bad("a::b", "c::d"), (0, OK.format(2) + OK.format(0)))
        self.assertEqual(code, 0)
        self.assertEqual(ran[1][-4:], ["--", "--exact", "a::b", "c::d"])

    def test_failing_twice_fails(self):
        self.assertNotEqual(self.tries(bad("a"), bad("a"))[0], 0)

    def test_not_found_the_second_time_fails(self):
        self.assertNotEqual(self.tries(bad("a"), (0, OK.format(0)))[0], 0)

    def test_what_is_not_one_test_failing_is_not_tried_again(self):
        for first in [
            (101, "error: could not compile `x`\n"),
            # 另一个测试程序崩掉了，没有说是哪一条
            bad("a", programs=1, listed=2),
            bad(*(f"t{i}" for i in range(MOST + 1))),
        ]:
            self.assertNotEqual(self.tries(first)[0], 0)
