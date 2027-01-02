package org.grinsight.fly;

public final class PersonNoticesTest {
    public static void main(String[] args) {
        PersonNotices notices = new PersonNotices();
        for (String quiet : new String[]{"dropped", "deferred", "reply_signed", ""}) check(notices.heard(quiet, "1") == null, quiet);
        check(notices.heard("message", "a") == PersonNotices.What.MESSAGE, "a message");
        check(notices.heard("message", "a") == null, "the same message once");
        check(notices.heard("needs_approval", "b") == PersonNotices.What.DECISION, "a payment to accept");
        check(notices.heard("waits_for_password", "locked") == PersonNotices.What.DECISION, "a payment while the money is locked");
        check(notices.heard("waits_for_password", "locked") == null, "told of once");
        for (int round = 0; round < 5; round++) check(notices.heard("needs_approval", "b") == null, "told at every round");
        for (int i = 0; i < 1000; i++) notices.heard("message", "n" + i);
        check(notices.heard("message", "a") != null, "what is kept does not grow");
        for (String code : new String[]{"en", "ru", "de", "fr", "ja", "ko", "zh", "tr", "es"}) {
            check(!PersonNotices.channel(code).isEmpty(), code);
            check(!PersonNotices.text(code, PersonNotices.What.MESSAGE).equals(PersonNotices.text(code, PersonNotices.What.DECISION)), code);
            check(code.equals("en") || !PersonNotices.text(code, PersonNotices.What.MESSAGE).equals(PersonNotices.text("en", PersonNotices.What.MESSAGE)), code);
        }
    }

    private static void check(boolean right, String what) {
        if (!right) throw new AssertionError(what);
    }
}
