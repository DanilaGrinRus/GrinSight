package org.grinsight.fly;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;

/**
 * Which wallet the wallet process opens. The first lives in "profile", as the
 * only one always did; the second in "profile-2", and so on. The window
 * writes one number into a file beside them (wallets.rs); a missing,
 * large or unreadable file, or any other content, means the first.
 */
final class WalletChoice {
    static final String FILE = "wallet.txt";
    static final int MOST = 20;

    private WalletChoice() {
    }

    static int number(byte[] content) {
        if (content == null || content.length == 0 || content.length > 8) return 1;
        // Same ASCII whitespace as wallets.rs, without trimming NUL.
        for (byte b : content) {
            if (b < ' ' && b != '\t' && b != '\n' && b != '\r' && b != '\f') return 1;
        }
        String text = new String(content, StandardCharsets.US_ASCII).trim();
        if (text.isEmpty() || text.length() > 2) return 1;
        for (int i = 0; i < text.length(); i++) {
            char digit = text.charAt(i);
            if (digit < '0' || digit > '9') return 1;
        }
        int number = Integer.parseInt(text);
        return number >= 1 && number <= MOST ? number : 1;
    }

    static String folder(int number) {
        return number <= 1 || number > MOST ? "profile" : "profile-" + number;
    }

    static String folder(File choice) {
        try {
            if (Files.isSymbolicLink(choice.toPath()) || !choice.isFile() || choice.length() > 8) return folder(1);
            return folder(number(Files.readAllBytes(choice.toPath())));
        } catch (IOException | SecurityException unreadable) {
            return folder(1);
        }
    }
}
