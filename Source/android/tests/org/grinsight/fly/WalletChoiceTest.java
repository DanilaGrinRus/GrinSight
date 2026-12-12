package org.grinsight.fly;

import java.nio.charset.StandardCharsets;

/** Offline contract: the number in the choice file and the folder it names. */
public final class WalletChoiceTest {
    private WalletChoiceTest() {
    }

    private static void check(boolean ok, String what) {
        if (!ok) throw new AssertionError(what);
    }

    private static int number(String text) {
        return WalletChoice.number(text.getBytes(StandardCharsets.US_ASCII));
    }

    public static void main(String[] args) {
        check(WalletChoice.folder(1).equals("profile"), "the first wallet stays where it was");
        check(WalletChoice.folder(2).equals("profile-2") && WalletChoice.folder(20).equals("profile-20"), "the others are its neighbours");
        check(WalletChoice.folder(0).equals("profile") && WalletChoice.folder(21).equals("profile") && WalletChoice.folder(-3).equals("profile"), "no folder outside the range");
        check(number("2") == 2 && number("02\r\n") == 2 && number(" 3\n") == 3 && number("20") == 20, "a number as the window writes it");
        for (String wrong : new String[] {"", "0", "21", "-2", "../x", "2 2", "999999999", "2a", "+2", "002", "2\0"}) {
            check(number(wrong) == 1, "anything else means the first: " + wrong);
        }
        check(WalletChoice.number(null) == 1 && WalletChoice.number(new byte[9]) == 1, "nothing, or too much");
        check(WalletChoice.folder(new java.io.File("no-such-wallet-choice-file")).equals("profile"), "a missing file means the first");
        System.out.println("the choice of a wallet and its folder: passed");
    }
}
