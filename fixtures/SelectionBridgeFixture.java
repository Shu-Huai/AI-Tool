import java.awt.BorderLayout;
import javax.swing.JFrame;
import javax.swing.JTextArea;
import javax.swing.SwingUtilities;

class SelectionBridgeFixture {
    public static void main(String[] args) {
        SwingUtilities.invokeLater(() -> {
            var frame = new JFrame("AI Tool Java Access Bridge Fixture");
            var sample = "JAB\n中文选区";
            var text = new JTextArea("prefix " + sample + " suffix", 4, 30);
            frame.setDefaultCloseOperation(JFrame.EXIT_ON_CLOSE);
            frame.setAutoRequestFocus(false);
            frame.setFocusableWindowState(false);
            frame.add(text, BorderLayout.CENTER);
            frame.pack();
            frame.setLocation(-20000, -20000);
            frame.setVisible(true);
            text.select(7, 7 + sample.length());
        });
    }
}
